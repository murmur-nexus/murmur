//! The credential gateway: how an artifact reaches a third-party API without holding its key.
//!
//! An artifact whose entry carries `gateway:` is handed [`CredentialGateway::guest_endpoint`] as
//! `MURMUR_GATEWAY_ENDPOINT` — and, for the configured inference driver, as
//! `MURMUR_INFERENCE_ENDPOINT` too — and builds its request URL from it as it would from the real
//! upstream. Its request leaves the guest through `wasi:http/outgoing-handler` into the store's
//! `NetworkPolicyHooks::send_request`, which hands a request addressed to [`GATEWAY_AUTHORITY`] to
//! [`CredentialGateway::send_for_call`]. The runtime therefore originates the upstream
//! connection — with TLS for an `https` endpoint — and the response future, body included, goes
//! back to the guest exactly as wasi-http produced it.
//!
//! The key attached to each request is the credential's value at the moment the request is sent,
//! so a key rotated in the global config, or injected by a controller, reaches the next request.
//! The request body is buffered so that a `401` can be answered by re-reading the credential and
//! resending once; the response never is.
//!
//! The gateway is not a listener. A WASM guest's requests reach it only as host calls over its
//! guest worker's private connection to `mur` (see `crate::guest_worker`), so there is no socket
//! to guard and nothing another process can connect to and spend the key through. The key never
//! leaves `mur`.
//!
//! No error this module returns carries the key or the rendered header.

use std::{
    collections::HashMap,
    future::Future,
    sync::Arc,
    time::{Duration, Instant},
};

use bytes::Bytes;
use http::{
    header::{self, HeaderName, HeaderValue},
    HeaderMap, Method, StatusCode, Uri, Version,
};
use http_body_util::{BodyExt, Full};
use murmur_artifact::UpstreamAuth;
use wasmtime_wasi_http::{Error as WasiHttpError, RequestOptions, WasiBody};

use crate::{
    errors::RuntimeError,
    gateway_credential::{CallRefusal, CredentialRefusalSlot, GatewayCredential},
    spend::SpendMeter,
};

/// The future a sent request's response comes with. It drives the rest of the connection, so the
/// response body arrives only while it runs.
pub(crate) type ConnectionIo = Box<dyn Future<Output = Result<(), WasiHttpError>> + Send>;

/// Sends `request` to the authority its URI names, over a connection of its own and with TLS for
/// an `https` URI, and returns once the response head has arrived.
pub(crate) async fn send_direct(
    request: http::Request<WasiBody>,
    options: Option<RequestOptions>,
) -> Result<(http::Response<WasiBody>, ConnectionIo), WasiHttpError> {
    let (response, io) = wasmtime_wasi_http::default_send_request(request, options).await?;
    Ok((response.map(BodyExt::boxed_unsync), Box::new(io)))
}

/// What the upstream did with the last request a gateway sent, as [`CredentialGateway::send`]
/// records it for the retry loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UpstreamOutcome {
    /// A response head arrived.
    Response {
        status: u16,
        /// The wait the response asked for through `retry-after-ms` or `retry-after`, parsed by
        /// [`crate::inference_retry::retry_after`] when the head arrived.
        retry_after: Option<Duration>,
    },
    /// The connection failed before a response head arrived.
    ConnectionFailed {
        /// [`crate::inference_retry::transient_connection_error`] of the failure.
        transient: bool,
    },
}

impl UpstreamOutcome {
    /// The response's status, when a response arrived.
    pub(crate) fn status(self) -> Option<u16> {
        match self {
            Self::Response { status, .. } => Some(status),
            Self::ConnectionFailed { .. } => None,
        }
    }

    /// The response's requested wait, when a response arrived and asked for one.
    pub(crate) fn retry_after(self) -> Option<Duration> {
        match self {
            Self::Response { retry_after, .. } => retry_after,
            Self::ConnectionFailed { .. } => None,
        }
    }
}

/// The authority `MURMUR_GATEWAY_ENDPOINT` names.
///
/// Never bound: nothing listens on it. It is recognised only inside the `send_request` hook of a
/// store that holds a gateway, where a request to it is rewritten at that gateway's upstream. A
/// request to it from any other store is an ordinary allow-list-checked request, and carries no
/// key.
pub(crate) const GATEWAY_AUTHORITY: &str = "127.0.0.1:9";

/// Whether a gateway's requests are admitted against the session's spend meter.
#[derive(Clone)]
pub(crate) enum GatewayMetering {
    /// A driver choice's gateway: the configured `transport: http` driver's, or an
    /// `inference.alternates` driver's. It sends nothing unless the meter holds an open admission.
    Inference(Arc<SpendMeter>),
    /// Every other gateway. It never reads the meter, and what its calls spend is not counted.
    Unmetered,
}

/// One artifact's credential gateway for one session.
pub(crate) struct CredentialGateway {
    /// The artifact whose store gets this gateway. No other store does.
    pub(crate) artifact: String,
    /// `gateway.endpoint`, parsed. Only its scheme, host and explicit port reach a request.
    upstream: url::Url,
    /// `upstream`'s authority as it goes on the wire: host plus the port only when one was written.
    upstream_authority: String,
    /// The artifact's own declaration of how its upstream takes the key.
    auth: UpstreamAuth,
    /// `gateway.api_key`, resolved at staging. `None` attaches nothing.
    credential: Option<Arc<GatewayCredential>>,
    pub(crate) metering: GatewayMetering,
}

/// When one call's requests through a gateway reached it and were answered.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct GatewayTiming {
    /// When the call's first request entered [`CredentialGateway::send_for_call`], whether it was
    /// then sent, failed to connect or was refused before sending.
    pub(crate) reached: Option<Instant>,
    /// When the last response head arrived from the upstream.
    pub(crate) responded: Option<Instant>,
}

/// One driver call's record of what its requests through the gateway met: the upstream's answer
/// to the last of them, when they reached the gateway and were answered, and whether the
/// credential was refused for one of them.
///
/// Belongs to the call, never to the shared [`CredentialGateway`], so calls of different tasks in
/// flight on one gateway at once each read their own outcome. Clones share the record.
#[derive(Debug, Clone, Default)]
pub(crate) struct GatewayCallRecord(Arc<std::sync::Mutex<CallRecord>>);

#[derive(Debug, Default)]
struct CallRecord {
    outcome: Option<UpstreamOutcome>,
    timing: GatewayTiming,
    refusal: Option<CallRefusal>,
}

impl GatewayCallRecord {
    fn with<T>(&self, f: impl FnOnce(&mut CallRecord) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// What became of the last request the call sent upstream — the resend's, when the gateway
    /// resent — or `None` when nothing was sent, including a request refused before sending.
    pub(crate) fn outcome(&self) -> Option<UpstreamOutcome> {
        self.with(|record| record.outcome)
    }

    pub(crate) fn timing(&self) -> GatewayTiming {
        self.with(|record| record.timing)
    }

    /// Whether the credential was refused for the call's last keyed request: refused locally, or
    /// answered `401` with no other value to resend.
    #[cfg(test)]
    pub(crate) fn credential_refused(&self) -> bool {
        self.refusal().is_some()
    }

    /// How the credential was refused for the call's last keyed request, as the call's own
    /// failure reports it; `None` when it was not.
    pub(crate) fn refusal(&self) -> Option<CallRefusal> {
        self.with(|record| record.refusal)
    }
}

impl GatewayTiming {
    /// Both instants as milliseconds after `started`, the start of the attempt they belong to.
    pub(crate) fn offsets_from(self, started: Instant) -> GatewayOffsets {
        let millis = |at: Instant| {
            u64::try_from(at.saturating_duration_since(started).as_millis()).unwrap_or(u64::MAX)
        };
        GatewayOffsets {
            reached_ms: self.reached.map(millis),
            responded_ms: self.responded.map(millis),
        }
    }
}

/// An attempt's [`GatewayTiming`] as the `inference` record writes it:
/// `gateway_reached_ms` and `upstream_responded_ms`, `None` for a moment that never came.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct GatewayOffsets {
    pub(crate) reached_ms: Option<u64>,
    pub(crate) responded_ms: Option<u64>,
}

impl std::fmt::Debug for CredentialGateway {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CredentialGateway")
            .field("artifact", &self.artifact)
            .field("upstream", &self.upstream.as_str())
            .field("auth", &self.auth)
            .field("credential", &self.credential)
            .field("metered", &self.is_metered())
            .finish()
    }
}

/// Every gateway a session holds, keyed so a store can be handed only its own artifact's.
#[derive(Debug, Default, Clone)]
pub(crate) struct GatewayTable {
    inference: Option<Arc<CredentialGateway>>,
    /// The metered gateways of `inference.alternates` drivers other than the primary's own.
    alternates: HashMap<String, Arc<CredentialGateway>>,
    by_artifact: HashMap<String, Arc<CredentialGateway>>,
}

impl GatewayTable {
    /// Adds `gateway`: as the inference gateway when it is metered, by its artifact otherwise.
    pub(crate) fn insert(&mut self, gateway: CredentialGateway) {
        let gateway = Arc::new(gateway);
        if gateway.is_metered() {
            self.inference = Some(gateway);
        } else {
            self.by_artifact.insert(gateway.artifact.clone(), gateway);
        }
    }

    /// Adds `gateway`, which is metered, as an alternate driver's: reachable only through
    /// [`Self::inference_for`], never through [`Self::inference`] or [`Self::for_artifact`].
    pub(crate) fn insert_alternate(&mut self, gateway: CredentialGateway) {
        debug_assert!(
            gateway.is_metered(),
            "an alternate driver's gateway is metered"
        );
        self.alternates
            .insert(gateway.artifact.clone(), Arc::new(gateway));
    }

    /// The configured inference driver's gateway, attached on the agent loop's primary-choice
    /// dispatch, a hook's `run-inference` and compaction.
    pub(crate) fn inference(&self) -> Option<&Arc<CredentialGateway>> {
        self.inference.as_ref()
    }

    /// The metered gateway of the driver choice on artifact `driver`: the primary's when `driver`
    /// is the configured driver, an alternate's otherwise. `None` for a driver no choice names, or
    /// whose credential could not be staged. Attached only on the agent loop's driver dispatch.
    pub(crate) fn inference_for(&self, driver: &str) -> Option<&Arc<CredentialGateway>> {
        self.inference
            .as_ref()
            .filter(|gateway| gateway.artifact == driver)
            .or_else(|| self.alternates.get(driver))
    }

    /// The gateway attached on every dispatch or instantiation of artifact `name`. Never the
    /// inference gateway, even when `name` is the inference driver: a driver reached by name
    /// through tool dispatch is not metered, so it gets none.
    pub(crate) fn for_artifact(&self, name: &str) -> Option<&Arc<CredentialGateway>> {
        self.by_artifact.get(name)
    }

    /// `text` with every value a credential in the table attaches replaced by
    /// [`crate::gateway_credential::REDACTED`]: the inference gateway's, every alternate's and
    /// every other artifact's, an injected credential's included.
    pub(crate) fn redact(&self, text: &str) -> String {
        self.iter()
            .filter_map(|gateway| gateway.credential())
            .fold(text.to_string(), |text, credential| {
                credential.redact(&text)
            })
    }

    /// Every gateway: the inference gateway first, then the alternates' by artifact name, then
    /// the rest by artifact name.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &Arc<CredentialGateway>> {
        let mut alternates: Vec<_> = self.alternates.values().collect();
        alternates.sort_by(|a, b| a.artifact.cmp(&b.artifact));
        let mut rest: Vec<_> = self.by_artifact.values().collect();
        rest.sort_by(|a, b| a.artifact.cmp(&b.artifact));
        self.inference.iter().chain(alternates).chain(rest)
    }
}

/// Everything of a guest request but its body, kept so the request can be rebuilt for a resend.
struct RequestHead {
    method: Method,
    uri: Uri,
    version: Version,
    headers: HeaderMap,
}

impl RequestHead {
    fn request(&self, body: Bytes) -> http::Request<WasiBody> {
        let mut request = http::Request::new(
            Full::new(body)
                .map_err(|never| match never {})
                .boxed_unsync(),
        );
        *request.method_mut() = self.method.clone();
        *request.uri_mut() = self.uri.clone();
        *request.version_mut() = self.version;
        *request.headers_mut() = self.headers.clone();
        request
    }
}

impl CredentialGateway {
    /// Builds the gateway for `artifact` against `endpoint`.
    ///
    /// Refuses an endpoint that is not an absolute `http`/`https` URL with a host, or that carries
    /// a query or fragment: the guest is handed only the endpoint's path, so either would be
    /// silently dropped. Also refuses `${` and userinfo, the two shapes under which the text of
    /// the endpoint and the host the key is sent to can differ. The manifest parser applies the
    /// same rules and the plain-`http`-to-loopback rule; this is the last check before a key has
    /// a destination.
    pub(crate) fn new(
        artifact: impl Into<String>,
        endpoint: &str,
        auth: UpstreamAuth,
        credential: Option<Arc<GatewayCredential>>,
        metering: GatewayMetering,
    ) -> Result<Self, RuntimeError> {
        let artifact = artifact.into();
        // The endpoint is not quoted: a refused one may carry a password in its userinfo.
        let refuse = |message: &str| {
            RuntimeError::Runtime(format!(
                "gateway.endpoint on artifact '{artifact}' {message}"
            ))
        };
        if endpoint.contains("${") {
            return Err(refuse("must be written literally; it is not interpolated"));
        }
        let upstream = url::Url::parse(endpoint).map_err(|_| refuse("is not a valid URL"))?;
        if !matches!(upstream.scheme(), "http" | "https") {
            return Err(refuse("must use http or https"));
        }
        if !upstream.username().is_empty() || upstream.password().is_some() {
            return Err(refuse("must not carry userinfo before '@'"));
        }
        if upstream.query().is_some() || upstream.fragment().is_some() {
            return Err(refuse("must not carry a query or fragment"));
        }
        let host = upstream
            .host_str()
            .ok_or_else(|| refuse("must name a host"))?;
        let upstream_authority = match upstream.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_string(),
        };
        Ok(Self {
            artifact,
            upstream,
            upstream_authority,
            auth,
            credential,
            metering,
        })
    }

    /// The artifact's credential, when `gateway.api_key` is set.
    pub(crate) fn credential(&self) -> Option<&Arc<GatewayCredential>> {
        self.credential.as_ref()
    }

    /// [`send_direct`], recording what became of the request in the call's record.
    async fn send_recorded(
        &self,
        request: http::Request<WasiBody>,
        options: Option<RequestOptions>,
        call: Option<&GatewayCallRecord>,
    ) -> Result<(http::Response<WasiBody>, ConnectionIo), WasiHttpError> {
        let sent = send_direct(request, options).await;
        let Some(call) = call else {
            return sent;
        };
        let outcome = match &sent {
            Ok((response, _)) => UpstreamOutcome::Response {
                status: response.status().as_u16(),
                retry_after: crate::inference_retry::retry_after(
                    response.headers(),
                    std::time::SystemTime::now(),
                ),
            },
            Err(error) => UpstreamOutcome::ConnectionFailed {
                transient: crate::inference_retry::transient_connection_error(error),
            },
        };
        call.with(|record| {
            if sent.is_ok() {
                record.timing.responded = Some(Instant::now());
            }
            record.outcome = Some(outcome);
        });
        sent
    }

    /// Whether this is the inference gateway, admitted against the spend meter.
    pub(crate) fn is_metered(&self) -> bool {
        matches!(self.metering, GatewayMetering::Inference(_))
    }

    /// The value of `MURMUR_GATEWAY_ENDPOINT` (and, for the inference gateway,
    /// `MURMUR_INFERENCE_ENDPOINT`): plain `http` to the gateway authority, carrying the upstream's
    /// path without a trailing `/`.
    pub(crate) fn guest_endpoint(&self) -> String {
        let path = self.upstream.path().trim_end_matches('/');
        format!("http://{GATEWAY_AUTHORITY}{path}")
    }

    /// The upstream's authority — host, and port when one was written — for the trace and for
    /// warnings. Never carries a path, query or key.
    pub(crate) fn upstream_host(&self) -> &str {
        &self.upstream_authority
    }

    /// The upstream's scheme, `http` or `https`, which decides whether the runtime's connection
    /// to it uses TLS.
    pub(crate) fn upstream_scheme(&self) -> &str {
        self.upstream.scheme()
    }

    /// Whether `uri` is addressed to the gateway.
    pub(crate) fn is_addressed_to_gateway(uri: &Uri) -> bool {
        uri.scheme_str() == Some("http")
            && uri.authority().map(|authority| authority.as_str()) == Some(GATEWAY_AUTHORITY)
    }

    /// [`Self::send_for_call`] with neither a refusal slot nor a call record.
    #[cfg(test)]
    pub(crate) async fn send(
        self: Arc<Self>,
        request: http::Request<WasiBody>,
        options: Option<RequestOptions>,
    ) -> Result<(http::Response<WasiBody>, ConnectionIo), WasiHttpError> {
        self.send_for_call(request, options, None, None).await
    }

    /// Sends one guest request to the upstream and returns the upstream's response unbuffered.
    ///
    /// The request carries the credential's current value. When the provider answers `401`, the
    /// credential is read again, since its source may have changed after the request read it; a
    /// value different from the one sent is attached to a single resend of the same bytes, and that
    /// response is returned whatever its status. An unchanged value is not resent — the same key
    /// cannot get a different answer — and the `401` is recorded as a rejection, as is a `401` to
    /// the resend. No other status is looked at; a rejection's response goes back to the guest as
    /// it is.
    ///
    /// A tool call's local refusal and standing `401` are also recorded in `refusals`, the call's
    /// own slot, at the point the request is refused; a driver call's outcome, timing and
    /// credential refusal are recorded in `call`, its own record.
    pub(crate) async fn send_for_call(
        self: Arc<Self>,
        request: http::Request<WasiBody>,
        options: Option<RequestOptions>,
        refusals: Option<CredentialRefusalSlot>,
        call: Option<GatewayCallRecord>,
    ) -> Result<(http::Response<WasiBody>, ConnectionIo), WasiHttpError> {
        let call = call.as_ref();
        if let Some(call) = call {
            call.with(|record| {
                record.timing.reached.get_or_insert_with(Instant::now);
            });
        }
        let refused = |refusal: Option<CallRefusal>| {
            if let Some(call) = call {
                call.with(|record| record.refusal = refusal);
            }
        };
        let Some(credential) = self.credential.clone() else {
            return self
                .send_recorded(self.rewrite(request, None)?, options, call)
                .await;
        };

        let (parts, body) = request.into_parts();
        let body = body.collect().await?.to_bytes();
        let head = RequestHead {
            method: parts.method,
            uri: parts.uri,
            version: parts.version,
            headers: parts.headers,
        };

        // An injected credential no controller has supplied, an OAuth credential with no usable
        // access token, or an optional credential found nowhere at launch: refused here, so the
        // upstream never sees a keyless request it would answer with a rejection of its own.
        let Some(sent) = credential.current().await else {
            if let Some(refusals) = &refusals {
                refusals.record(credential.local_refusal());
            }
            refused(Some(credential.unsent_refusal()));
            return Err(WasiHttpError::InternalError(Some(
                credential.local_refusal_message(),
            )));
        };
        let response = self
            .send_recorded(
                self.rewrite(head.request(body.clone()), Some(&sent))?,
                options,
                call,
            )
            .await?;
        if response.0.status() != StatusCode::UNAUTHORIZED {
            credential.clear_rejection();
            refused(None);
            return Ok(response);
        }

        let reread = credential.reread_after_rejection(&sent).await;
        let Some(reread) = reread.filter(|reread| *reread != sent) else {
            let rejection = credential
                .record_rejection(StatusCode::UNAUTHORIZED.as_u16(), false)
                .await;
            if let Some(refusals) = &refusals {
                refusals.record(credential.standing_rejection());
            }
            refused(Some(CallRefusal::Rejected(rejection)));
            return Ok(response);
        };
        drop(response);

        let resent = self
            .send_recorded(
                self.rewrite(head.request(body), Some(&reread))?,
                options,
                call,
            )
            .await?;
        if resent.0.status() == StatusCode::UNAUTHORIZED {
            let rejection = credential
                .record_rejection(StatusCode::UNAUTHORIZED.as_u16(), true)
                .await;
            if let Some(refusals) = &refusals {
                refusals.record(credential.standing_rejection());
            }
            refused(Some(CallRefusal::Rejected(rejection)));
        } else {
            credential.clear_rejection();
            refused(None);
        }
        Ok(resent)
    }

    /// Readdresses a guest request at the upstream and attaches `key`.
    ///
    /// Every header named like `auth.header` is removed and, when a key is given, exactly one is
    /// inserted, marked sensitive. The URI keeps the request's own path and query and takes the
    /// upstream's scheme and authority, so the upstream scheme decides TLS. The body is moved
    /// through untouched. `host` is replaced too: the guest addressed the gateway's authority.
    fn rewrite(
        &self,
        request: http::Request<WasiBody>,
        key: Option<&str>,
    ) -> Result<http::Request<WasiBody>, WasiHttpError> {
        let (mut parts, body) = request.into_parts();

        let header = HeaderName::from_bytes(self.auth.header.as_bytes())
            .map_err(|_| WasiHttpError::InternalError(None))?;
        parts.headers.remove(&header);
        if let Some(key) = key {
            let mut value = HeaderValue::from_str(&self.auth.render(key))
                .map_err(|_| WasiHttpError::InternalError(None))?;
            value.set_sensitive(true);
            parts.headers.insert(header, value);
        }

        readdress(&mut parts, self.upstream.scheme(), &self.upstream_authority)?;
        Ok(http::Request::from_parts(parts, body))
    }
}

/// Point a guest request at `scheme://authority`, keeping the guest's own path and query.
///
/// `host` must be replaced, not left alone: wasi-http sets it from the authority the guest
/// addressed, and nothing downstream corrects it.
pub(crate) fn readdress(
    parts: &mut http::request::Parts,
    scheme: &str,
    authority: &str,
) -> Result<(), WasiHttpError> {
    let mut uri = Uri::builder().scheme(scheme).authority(authority);
    if let Some(path_and_query) = parts.uri.path_and_query() {
        uri = uri.path_and_query(path_and_query.clone());
    }
    parts.uri = uri
        .build()
        .map_err(|_| WasiHttpError::HttpRequestUriInvalid)?;
    parts.headers.insert(
        header::HOST,
        HeaderValue::from_str(authority).map_err(|_| WasiHttpError::HttpRequestUriInvalid)?,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use http_body_util::Empty;
    use murmur_artifact::ApiKeyReference;

    use super::*;

    const KEY: &str = "sk-unit-gateway-marker";

    fn auth(header: &str, value: &str) -> UpstreamAuth {
        UpstreamAuth {
            header: header.to_string(),
            value: value.to_string(),
        }
    }

    fn gateway(endpoint: &str, auth: UpstreamAuth, key: Option<&str>) -> CredentialGateway {
        let credential = key.map(|key| {
            Arc::new(
                GatewayCredential::resolve(
                    "driver",
                    &ApiKeyReference::Literal(key.to_string()),
                    None,
                )
                .unwrap(),
            )
        });
        CredentialGateway::new(
            "driver",
            endpoint,
            auth,
            credential,
            GatewayMetering::Inference(Arc::new(SpendMeter::unlimited())),
        )
        .unwrap()
    }

    /// A guest request as wasi-http hands it to the `send_request` hook: `host` already set to the
    /// authority the guest addressed.
    fn request(uri: &str, headers: &[(&str, &str)]) -> http::Request<WasiBody> {
        let host = uri.parse::<Uri>().unwrap().authority().unwrap().to_string();
        let mut builder = http::Request::builder()
            .method("POST")
            .uri(uri)
            .header(header::HOST, host);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        builder
            .body(
                Empty::<bytes::Bytes>::new()
                    .map_err(|err| match err {})
                    .boxed_unsync(),
            )
            .unwrap()
    }

    #[test]
    fn credential_gateway_replaces_a_forged_header_of_any_case_with_one_sensitive_header() {
        let gateway = gateway(
            "https://api.anthropic.com",
            auth("x-api-key", "{key}"),
            Some(KEY),
        );
        let forged = request(
            "http://127.0.0.1:9/v1/messages",
            &[
                ("X-API-KEY", "forged-upper"),
                ("x-api-key", "forged-lower"),
                ("content-type", "application/json"),
            ],
        );
        let rewritten = gateway.rewrite(forged, Some(KEY)).unwrap();
        let values: Vec<_> = rewritten.headers().get_all("x-api-key").iter().collect();
        assert_eq!(values.len(), 1);
        assert_eq!(values[0], KEY);
        assert!(values[0].is_sensitive());
        assert_eq!(rewritten.headers()["content-type"], "application/json");
    }

    #[test]
    fn credential_gateway_renders_a_bearer_template() {
        let gateway = gateway(
            "https://api.openai.com/v1",
            auth("Authorization", "Bearer {key}"),
            Some(KEY),
        );
        let rewritten = gateway
            .rewrite(
                request("http://127.0.0.1:9/v1/chat/completions", &[]),
                Some(KEY),
            )
            .unwrap();
        assert_eq!(
            rewritten.headers()["authorization"],
            format!("Bearer {KEY}").as_str()
        );
    }

    #[test]
    fn credential_gateway_keeps_the_request_path_and_query_and_takes_the_upstream_scheme() {
        let gateway = gateway(
            "https://api.moonshot.ai/v1",
            auth("Authorization", "Bearer {key}"),
            Some(KEY),
        );
        let rewritten = gateway
            .rewrite(
                request("http://127.0.0.1:9/v1/chat/completions?x=1", &[]),
                Some(KEY),
            )
            .unwrap();
        assert_eq!(
            rewritten.uri().to_string(),
            "https://api.moonshot.ai/v1/chat/completions?x=1"
        );
        let hosts: Vec<_> = rewritten.headers().get_all("host").iter().collect();
        assert_eq!(
            hosts,
            vec!["api.moonshot.ai"],
            "the gateway's host is replaced"
        );
    }

    #[test]
    fn credential_gateway_sends_plain_http_to_an_http_upstream_with_its_port() {
        let gateway = gateway(
            "http://localhost:11434",
            auth("x-api-key", "{key}"),
            Some(KEY),
        );
        let rewritten = gateway
            .rewrite(request("http://127.0.0.1:9/api/chat", &[]), Some(KEY))
            .unwrap();
        assert_eq!(
            rewritten.uri().to_string(),
            "http://localhost:11434/api/chat"
        );
        assert_eq!(rewritten.headers()["host"], "localhost:11434");
    }

    #[test]
    fn credential_gateway_without_a_key_attaches_nothing_and_still_strips_the_forged_header() {
        let gateway = gateway(
            "https://api.anthropic.com",
            auth("x-api-key", "{key}"),
            None,
        );
        assert!(gateway.credential().is_none());
        let rewritten = gateway
            .rewrite(
                request("http://127.0.0.1:9/v1/messages", &[("X-Api-Key", "forged")]),
                None,
            )
            .unwrap();
        assert!(rewritten.headers().get("x-api-key").is_none());
    }

    #[test]
    fn credential_gateway_guest_endpoint_carries_the_upstream_path() {
        let bare = gateway(
            "https://api.anthropic.com",
            auth("x-api-key", "{key}"),
            None,
        );
        assert_eq!(bare.guest_endpoint(), "http://127.0.0.1:9");
        let pathed = gateway(
            "https://api.moonshot.ai/v1",
            auth("x-api-key", "{key}"),
            None,
        );
        assert_eq!(pathed.guest_endpoint(), "http://127.0.0.1:9/v1");
        let trailing = gateway(
            "https://api.moonshot.ai/v1/",
            auth("x-api-key", "{key}"),
            None,
        );
        assert_eq!(trailing.guest_endpoint(), "http://127.0.0.1:9/v1");
    }

    #[test]
    fn credential_gateway_refuses_an_endpoint_with_a_query_or_fragment() {
        for endpoint in [
            "https://api.example.com/v1?x=1",
            "https://api.example.com/#f",
        ] {
            let err = CredentialGateway::new(
                "web-search",
                endpoint,
                auth("x-api-key", "{key}"),
                None,
                GatewayMetering::Unmetered,
            )
            .unwrap_err();
            assert!(err.to_string().contains("gateway.endpoint"), "{err}");
            assert!(err.to_string().contains("artifact 'web-search'"), "{err}");
        }
    }

    /// wasi-http's sender issues exactly one request: a `3xx` goes back to the guest as the
    /// response, and the key never follows its `Location`.
    #[test]
    fn gateway_does_not_follow_a_redirect() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let elsewhere = TcpListener::bind("127.0.0.1:0").unwrap();
        elsewhere.set_nonblocking(true).unwrap();
        let location = format!("http://{}/stolen", elsewhere.local_addr().unwrap());

        let redirecting = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", redirecting.local_addr().unwrap());
        let first = std::thread::spawn(move || {
            let (mut stream, _) = redirecting.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap() == 1 {
                head.push(byte[0]);
            }
            write!(
                stream,
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: {location}\r\nContent-Length: 0\r\n\
                 Connection: close\r\n\r\n"
            )
            .unwrap();
            String::from_utf8_lossy(&head).to_lowercase()
        });

        let upstream_authority = endpoint.trim_start_matches("http://").to_string();
        let gateway = Arc::new(gateway(&endpoint, auth("x-api-key", "{key}"), Some(KEY)));
        let options = RequestOptions {
            connect_timeout: Some(Duration::from_secs(5)),
            first_byte_timeout: Some(Duration::from_secs(5)),
            between_bytes_timeout: Some(Duration::from_secs(5)),
        };
        let rt = tokio::runtime::Runtime::new().unwrap();
        let call = GatewayCallRecord::default();
        let status = rt.block_on(async {
            let (response, _io) = Arc::clone(&gateway)
                .send_for_call(
                    request("http://127.0.0.1:9/v1/probe", &[]),
                    Some(options),
                    None,
                    Some(call.clone()),
                )
                .await
                .unwrap();
            response.status()
        });
        assert_eq!(status, StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(call.outcome().and_then(UpstreamOutcome::status), Some(307));

        let head = first.join().unwrap();
        assert!(head.contains(&format!("x-api-key: {KEY}")), "{head}");
        assert!(
            head.contains(&format!("host: {upstream_authority}\r\n")),
            "{head}"
        );
        assert!(!head.contains("127.0.0.1:9\r\n"), "{head}");
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            elsewhere.accept().is_err(),
            "the redirect target must receive no connection"
        );
    }

    /// A keyed request an injected credential cannot key is refused before anything is sent, so
    /// the gateway holds no upstream status for the failed call to record.
    #[test]
    fn a_refused_request_leaves_no_upstream_status() {
        use std::net::TcpListener;

        let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
        upstream.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}", upstream.local_addr().unwrap());
        let secrets = Arc::new(crate::control_plane::InjectedSecrets::new(&[
            "UNIT_SECRET".to_string()
        ]));
        let credential = Arc::new(GatewayCredential::injected(
            "driver",
            "UNIT_SECRET",
            secrets,
        ));
        let gateway = Arc::new(
            CredentialGateway::new(
                "driver",
                &endpoint,
                auth("x-api-key", "{key}"),
                Some(credential),
                GatewayMetering::Inference(Arc::new(SpendMeter::unlimited())),
            )
            .unwrap(),
        );
        let rt = tokio::runtime::Runtime::new().unwrap();
        let call = GatewayCallRecord::default();
        let refused = rt.block_on(async {
            Arc::clone(&gateway)
                .send_for_call(
                    request("http://127.0.0.1:9/v1/messages", &[]),
                    None,
                    None,
                    Some(call.clone()),
                )
                .await
        });
        let Err(WasiHttpError::InternalError(Some(message))) = refused else {
            panic!("an uninjected credential refuses the request");
        };
        assert!(message.contains("has not been injected"), "{message}");
        assert_eq!(call.outcome(), None);
        assert!(call.credential_refused());
        let timing = call.timing();
        assert!(
            timing.reached.is_some(),
            "a refused request still reached the gateway"
        );
        assert_eq!(timing.responded, None);
        std::thread::sleep(Duration::from_millis(100));
        assert!(upstream.accept().is_err(), "nothing reached the upstream");
    }

    /// Two calls in flight on one gateway each have their own slot and record: the call whose
    /// `401` stood holds `E-RUN-072` and its own status, the call the upstream accepted holds no
    /// refusal and its `200`, whichever answer arrived last.
    #[test]
    fn a_standing_rejection_reaches_only_the_refused_calls_slot() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", upstream.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = upstream.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap() == 1 {
                    head.push(byte[0]);
                }
                let status = if head.starts_with(b"POST /refused ") {
                    "401 Unauthorized"
                } else {
                    "200 OK"
                };
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
            }
        });
        let gateway = Arc::new(gateway(&endpoint, auth("x-api-key", "{key}"), Some(KEY)));
        let (refused_call, accepted_call) = (
            CredentialRefusalSlot::default(),
            CredentialRefusalSlot::default(),
        );
        let (refused_record, accepted_record) =
            (GatewayCallRecord::default(), GatewayCallRecord::default());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (refused, accepted) = rt.block_on(async {
            tokio::join!(
                Arc::clone(&gateway).send_for_call(
                    request("http://127.0.0.1:9/refused", &[]),
                    None,
                    Some(refused_call.clone()),
                    Some(refused_record.clone()),
                ),
                Arc::clone(&gateway).send_for_call(
                    request("http://127.0.0.1:9/accepted", &[]),
                    None,
                    Some(accepted_call.clone()),
                    Some(accepted_record.clone()),
                ),
            )
        });
        server.join().unwrap();
        assert_eq!(refused.unwrap().0.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(accepted.unwrap().0.status(), StatusCode::OK);
        assert_eq!(
            refused_call.take(),
            Some(crate::gateway_credential::CredentialRefusal {
                code: crate::gateway_credential::E_RUN_072,
                credential: None,
            }),
            "a literal key has no name"
        );
        assert_eq!(accepted_call.take(), None);
        assert!(refused_record.credential_refused());
        assert_eq!(
            refused_record.outcome().and_then(UpstreamOutcome::status),
            Some(401)
        );
        assert!(!accepted_record.credential_refused());
        assert_eq!(
            accepted_record.outcome().and_then(UpstreamOutcome::status),
            Some(200)
        );
    }

    /// A `429`'s `retry-after` is recorded with its status in the call's record.
    #[test]
    fn gateway_records_a_status_with_its_retry_after() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", upstream.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = upstream.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap() == 1 {
                head.push(byte[0]);
            }
            write!(
                stream,
                "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 7\r\nContent-Length: 0\r\n\
                 Connection: close\r\n\r\n"
            )
            .unwrap();
        });
        let gateway = Arc::new(gateway(&endpoint, auth("x-api-key", "{key}"), Some(KEY)));
        let rt = tokio::runtime::Runtime::new().unwrap();
        let call = GatewayCallRecord::default();
        let status = rt.block_on(async {
            let (response, _io) = Arc::clone(&gateway)
                .send_for_call(
                    request("http://127.0.0.1:9/v1/messages", &[]),
                    None,
                    None,
                    Some(call.clone()),
                )
                .await
                .unwrap();
            response.status()
        });
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        server.join().unwrap();
        let timing = call.timing();
        let (Some(reached), Some(responded)) = (timing.reached, timing.responded) else {
            panic!("an answered request records both instants: {timing:?}");
        };
        assert!(reached <= responded);
        assert_eq!(
            call.outcome(),
            Some(UpstreamOutcome::Response {
                status: 429,
                retry_after: Some(Duration::from_secs(7)),
            })
        );
        assert!(!call.credential_refused());
    }

    /// A refused connection is recorded as a connection failure that is not transient, on the
    /// keyless branch as on the keyed one, and carries no status.
    #[test]
    fn gateway_records_a_refused_connection_as_not_transient() {
        let port = {
            let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            probe.local_addr().unwrap().port()
        };
        let endpoint = format!("http://127.0.0.1:{port}");
        let rt = tokio::runtime::Runtime::new().unwrap();
        for key in [Some(KEY), None] {
            let gateway = Arc::new(gateway(&endpoint, auth("x-api-key", "{key}"), key));
            let call = GatewayCallRecord::default();
            let sent = rt.block_on(async {
                Arc::clone(&gateway)
                    .send_for_call(
                        request("http://127.0.0.1:9/v1/messages", &[]),
                        None,
                        None,
                        Some(call.clone()),
                    )
                    .await
            });
            assert!(sent.is_err());
            assert_eq!(
                call.outcome(),
                Some(UpstreamOutcome::ConnectionFailed { transient: false }),
                "key {key:?}"
            );
            let timing = call.timing();
            assert!(timing.reached.is_some(), "key {key:?}");
            assert_eq!(timing.responded, None, "no response head arrived");
        }
    }

    #[test]
    fn timing_offsets_count_from_the_attempts_start() {
        let started = Instant::now();
        let timing = GatewayTiming {
            reached: Some(started + Duration::from_millis(40)),
            responded: None,
        };
        assert_eq!(
            timing.offsets_from(started),
            GatewayOffsets {
                reached_ms: Some(40),
                responded_ms: None,
            }
        );
    }

    #[test]
    fn gateway_table_redacts_every_credential_it_holds() {
        let mut table = GatewayTable::default();
        table.insert(gateway(
            "https://api.example.com",
            auth("x-api-key", "{key}"),
            Some(KEY),
        ));
        let alternate = Arc::new(
            GatewayCredential::resolve(
                "alt-driver",
                &ApiKeyReference::Literal("sk-unit-alternate-marker".to_string()),
                None,
            )
            .unwrap(),
        );
        table.insert_alternate(
            CredentialGateway::new(
                "alt-driver",
                "https://alt.example.com",
                auth("authorization", "Bearer {key}"),
                Some(alternate),
                GatewayMetering::Inference(Arc::new(SpendMeter::unlimited())),
            )
            .unwrap(),
        );
        let search = Arc::new(
            GatewayCredential::resolve(
                "web-search",
                &ApiKeyReference::Literal("sk-unit-search-marker".to_string()),
                None,
            )
            .unwrap(),
        );
        table.insert(
            CredentialGateway::new(
                "web-search",
                "https://search.example.com",
                auth("x-api-key", "{key}"),
                Some(search),
                GatewayMetering::Unmetered,
            )
            .unwrap(),
        );
        let text = format!(
            "x-api-key: {KEY} / Bearer sk-unit-alternate-marker / sk-unit-search-marker / {KEY}"
        );
        assert_eq!(
            table.redact(&text),
            "x-api-key: [redacted] / Bearer [redacted] / [redacted] / [redacted]"
        );
        assert_eq!(GatewayTable::default().redact(&text), text);
    }

    #[test]
    fn credential_gateway_refuses_userinfo() {
        for endpoint in [
            "https://user:sk-in-url@api.example.com",
            "https://user@api.example.com",
            "https://api.example.com@127.0.0.1:8443",
            "https://${PROVIDER_HOST}/v1",
        ] {
            let err = CredentialGateway::new(
                "web-search",
                endpoint,
                auth("x-api-key", "{key}"),
                None,
                GatewayMetering::Unmetered,
            )
            .unwrap_err();
            assert!(err.to_string().contains("gateway.endpoint"), "{err}");
            assert!(err.to_string().contains("artifact 'web-search'"), "{err}");
            assert!(!err.to_string().contains("sk-in-url"), "{err}");
        }
    }

    #[test]
    fn credential_gateway_debug_redacts_the_key() {
        let gateway = gateway(
            "https://api.anthropic.com",
            auth("x-api-key", "{key}"),
            Some(KEY),
        );
        let debug = format!("{gateway:?}");
        assert!(!debug.contains(KEY), "{debug}");
        assert!(debug.contains("value: \"<redacted>\""), "{debug}");
    }

    #[test]
    fn credential_gateway_recognises_only_its_own_plain_http_authority() {
        let uri = |s: &str| s.parse::<Uri>().unwrap();
        assert!(CredentialGateway::is_addressed_to_gateway(&uri(
            "http://127.0.0.1:9/v1"
        )));
        assert!(!CredentialGateway::is_addressed_to_gateway(&uri(
            "https://127.0.0.1:9/v1"
        )));
        assert!(!CredentialGateway::is_addressed_to_gateway(&uri(
            "http://127.0.0.1:90/v1"
        )));
        assert!(!CredentialGateway::is_addressed_to_gateway(&uri(
            "http://localhost:9/v1"
        )));
    }
}
