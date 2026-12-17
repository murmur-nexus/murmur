<!-- Manifest property tooltips — auto-appended to every page via pymdownx.snippets -->

*[artifacts[].runtime]: tool: tool visible to model · default | driver: inference driver · hidden | hook: lifecycle observer · hidden | skill: guidance file · agent reads voluntarily

*[artifacts[].source]: local skill folder or SKILL.md · default on for skills · bypasses registry

*[capabilities.filesystem.allow]: path prefixes the tool may use as a repo root · validated before any git operation

*[capabilities.network.allow]: host/URL patterns the agent may connect to

*[capabilities.filesystem.scope]: relative workdir subtree preopened as current directory

*[artifacts[].capabilities]: optional per-artifact grant · narrows one tool/driver below ceiling · absent = full ceiling

*[artifacts[].capabilities.network.allow]: hosts one artifact may reach · intersected with ceiling · [] = deny all

*[artifacts[].capabilities.filesystem.scope]: workdir subtree one artifact preopens instead of whole workdir

*[capabilities.shell.allow]: bare binary names (e.g. bash · jq) the agent may invoke as tools

*[capabilities.shell.strip_env]: glob patterns for env vars to strip from subprocesses

*[capabilities.shell.baseline_env]: env var patterns to keep after strip_env runs

*[context.max_tokens]: context window the input budget is cut from · default: the driver's models: entry for the model · no window, no compaction

*[inference.max_tokens]: per-turn output cap · sent to the driver as max_tokens · default: the driver's models: entry for the model · http transport only · not the context window

*[inference.model]: model identifier string · e.g. claude-sonnet-4-6 · claude-opus-4-7 · claude-haiku-4-5-20251001

*[inference.driver.artifact]: inference driver artifact name · must use runtime: driver

*[inference.compaction.threshold]: float 0.0–1.0 · fraction of the input budget that triggers compaction · default 0.98

*[inference.compaction.model]: model override for compaction calls · defaults to primary inference model

*[inference.compaction.max_tokens]: output cap of the compaction call · default: driver's ceiling for the model · refused above it (E-RUN-054)

*[inference.compaction.driver_config]: keys laid over inference.driver.config · compaction call only · shallow

*[inference.compaction.system_prompt]: system prompt override for compaction calls · passed verbatim to the compaction hook · defaults to none, hook picks its own default

*[inference.system_prompt]: inline system prompt · injected on every API call · exclusive with system_prompt_file

*[inference.system_prompt_file]: file path relative to the manifest, installed or not · used as system prompt · exclusive with system_prompt

*[network.internal_port]: fixed port the worker binds on · OS-assigned when omitted · errors if port already in use

*[exports.peer_tasks.accept]: true: serve tasks other capsules send | false: refuse them 403 · default

*[network.authentication]: door refuses callers without token · bearer only · required on every member of roster with edges

*[lifecycle.task_acceptance]: none: task.md only | single: one task then exit · default | queue: serial task queue

*[lifecycle.after_task]: exit: stop after task · default | sleep: wait for next task · use with queue

*[lifecycle.queue_depth]: integer · pending task buffer · default 1 · excess tasks rejected
*[lifecycle.max_running]: integer 1–16 · tasks run at once · one per context · default 1 · queue + sleep only

*[mur_version]: the deploy.mur_version pin — the mur release mur deploy installs on the target · omit to use the running version

*[capabilities.spawn.allow]: full names of capsules this capsule may delegate to · non-empty adds delegate-task

*[capabilities.spawn.dispatch]: true: adds dispatch-task · outcome arrives as new task · needs queue + sleep | false: default

*[lifecycle.delegation_deadline_secs]: seconds a started sub-capsule may run · default 600 · then ended as terminated

*[lifecycle.conversation]: absent: each task independent, record kept | stateless: each task independent, no record kept | threaded: tasks share history per contextId

*[observability.otel_endpoint]: OTLP/HTTP endpoint for span export · absent = no external telemetry

*[observability.eval.dataset_id]: labels dataset_run records in eval.jsonl

*[observability.eval.scorers]: scorer types: exit_ok | max_turns | max_tokens | tool_sequence

*[capabilities.containment]: advisory: no kernel enforcement · default | scoped: Landlock + seccomp | sealed: composed root · refuses launch when host falls short

*[context.record]: on: keep durable conversation record · default | off: nothing written

*[context.record_store]: directory under ~/.murmur/conversations/ · default: capsule name

*[context.seed_budget]: float 0.0–1.0 · fraction of the input budget a task-start seed may occupy · default 0.10

*[context.seed_overflow_margin]: float 0.0–1.0 · slack above seed_budget before trimming or summarizing · default 0.10

*[capabilities.conversation.read]: bool · grants a hook read access to the conversation record · required, never inferred

*[capabilities.state]: durable directory outside the workdir · keyed by capsule · unreachable by the capsule's own file tools

*[inference.transport]: http: WASM driver calls a provider API · default | process: process driver runs a harness CLI as a subprocess

*[inference.command]: executable run instead of the one the process driver's describe() names · process transport only

*[inference.max_turns]: model steps one task may take · a message or a tool call is one turn · default: no cap

*[capabilities.env.allow]: environment variable names the harness subprocess may see · the whole environment it gets · process transport only
*[capabilities.install.tool]: tool artifacts a running capsule may pull · exact name | scope/prefix* | *
*[capabilities.install.from]: stores: project then global store · default | stores, sources: also scope's GitHub source
*[capabilities.shell.interpreter_runtime]: binary + host dirs · read · execute · list_dir optional · fires W-SEC-009
*[capabilities.resources.memory_bytes]: RLIMIT_AS per command · address space not RAM · default 32 GiB · node needs 32 GiB+
*[capabilities.resources.cgroup_memory_bytes]: memory.max · whole command tree · real RAM cap · default 4 GiB
*[lifecycle.done_check]: command run when agent stops · exit 0 ends task · limit: reopens · 0 = record only
*[code_mode.repl]: scope/name of one runtime: tool artifact · one instance per session · only artifact linked to bus
*[code_mode.detach_after_secs]: seconds before model's call moves to background · returns work id · unset: runs until return
*[code_mode.tools_visible]: true: model offered every tool · default | false: code mode tool only · plus background-command
*[capabilities.session_status.read]: true: offers session-status tool | absent or false: no tool · default
*[inference.system_prompt_artifact]: artifacts entry name · its payload bound as system prompt
*[inference.compaction.system_prompt_file]: file passed verbatim as compaction prompt · relative to manifest · excludes system_prompt
*[inference.compaction.dump_summaries]: true: each compaction appends to out/compaction-summaries.jsonl | false: default
*[inference.max_session_tokens]: total inference tokens per session · absent: no ceiling
*[lifecycle.input_timeout_secs]: seconds to wait for request-input reply · absent: wait indefinitely
*[programs.<program>.download]: pinned download per platform · absent: default
*[capabilities.resources.cgroup_pids_max]: pids.max · task count across command tree · default 256
*[capabilities.filesystem.workdir_exec]: true: workdir files executable · caps at advisory | false: default
*[capabilities.resources.workdir_max_bytes]: ceiling on workdir · temp · home together · crossing ends session E-RUN-013
*[capabilities.harness.paths]: host folders process harness may use · path + read or read-write · must cover driver's declared needs
*[deploy.mur_version]: mur release installed on target · default: running mur
*[capabilities.resources]: per-command and cgroup limits · memory · cpu · pids · workdir size
*[auth.requirement]: required: needs credential | optional: works without · does more with one | none: needs none · no methods | absent: undeclared
*[auth.methods]: ways to present credential · any one satisfies · each: kind · credential name · endpoint | absent under requirement none
*[oauth.NAME.token_url]: provider endpoint minting access tokens · required
*[oauth.NAME.authorize_url]: provider sign-in page · needed by mur auth login
*[oauth.NAME.client_id]: OAuth client registered with provider · required
*[oauth.NAME.client_secret]: ${NAME} reference to client secret · never secret itself
*[oauth.NAME.scopes]: scopes requested at sign in · default: none
*[oauth.NAME.authorize_params]: extra sign-in page parameters · e.g. access_type: offline
