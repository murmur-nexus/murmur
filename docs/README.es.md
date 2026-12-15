# murmur

![Version](https://img.shields.io/github/v/release/murmur-nexus/murmur?style=for-the-badge&color=0000FF)
![GitHub License](https://img.shields.io/github/license/murmur-nexus/murmur?style=for-the-badge&color=00F0D0)


**Una capa de infraestructura para cargas de trabajo de IA. Empaqueta cualquier agente una vez y ejecútalo en cualquier máquina, de forma reproducible y aislada.**

[English](../README.md) · [简体中文](README.zh-CN.md) · [Español](README.es.md)

![murmur: your agent is a file](content/assets/img/murmur-header-agent-is-a-file.png)

[Primeros pasos](#primeros-pasos) · [Cómo funciona](#cómo-funciona) · [¿Por qué Murmur?](#por-qué-murmur) · [Documentación](https://docs.murmur.nexus) · [Sitio web](https://murmur.rs)

<br><p align="center">·</p>

Ejecuta un agente en un sandbox y después demuestra criptográficamente lo que hizo.

Murmur empaqueta tu agente como una única cápsula (capsule): inferencia, herramientas, skills y configuración, todo declarado en un solo manifiesto. Se ejecuta en tu propia infraestructura y no llama a nada que no hayas declarado. Como todo es explícito, puedes leer lo que hace el agente, fijarlo para que cada ejecución se comporte igual, compartirlo para que tu equipo use un entorno idéntico y confiar en que no puede ir más allá de lo que le concediste.

## Primeros pasos

### Instalación

macOS (Apple Silicon / Intel) y Linux x86_64
```bash
curl -fsSL https://install.murmur.rs | sh
```

Los binarios de Linux requieren glibc 2.34 o superior (Debian 12+, Ubuntu 22.04+, RHEL 9+). En sistemas más antiguos, otras plataformas o hosts con AppArmor (Ubuntu 23.10+), consulta [Instalar mur](https://docs.murmur.nexus/getting-started/install/), o compila desde el código fuente con `cargo install murmur-cli` tras los requisitos de [BUILD.md](../BUILD.md).

## Cómo funciona

![](https://murmur-static.s3.eu-north-1.amazonaws.com/assets/mur-how-it-works-github.png)

### Crea un manifiesto

Declara una cápsula en `murmur.yaml`: su driver, el proveedor al que accede ese driver y cómo se ejecuta la inferencia. Ejecuta primero `mur install -g murmur/driver-anthropic` y sustituye `<VERSION>` por la versión que instala.

`murmur.yaml`
```yaml
name: my-capsule
version: "1.0.0"

artifacts:
  - name: murmur/driver-anthropic
    version: "<VERSION>"
    runtime: driver
    gateway:
      endpoint: https://api.anthropic.com
      api_key: ${ANTHROPIC_API_KEY}

inference:
  transport: http
  model: claude-sonnet-5-5
  driver:
    artifact: murmur/driver-anthropic
```

### Ejecuta la cápsula

En el mismo directorio, descarga el driver declarado y ejecuta la cápsula con una tarea:

```bash
mur config set -g credentials.ANTHROPIC_API_KEY sk-ant-...
mur install
mur run --task "When I say Ping you say?" --output result.txt
```

`--output` escribe la respuesta del agente en `result.txt`, por ejemplo:

```bash
> cat result.txt
Pong!
```

¿Prefieres una suscripción a una clave de API? Consulta el [quickstart](https://docs.murmur.nexus/getting-started/quickstart/#want-to-use-a-subscription). Todas las opciones del manifiesto están en la [referencia del manifiesto](https://docs.murmur.nexus/reference/manifest/).

## ¿Por qué Murmur?

Los harnesses de agentes cambian sin previo aviso y cada proveedor impone opiniones que tienes que sortear. Murmur apuesta por lo contrario: un manifiesto es todo el contrato, definido por ti. Si eres dueño del dominio de conocimiento, también deberías serlo del harness.

- Cápsulas aisladas en sandbox WASM, con capacidades acotadas por defecto
- Artefactos reproducibles, fijados y versionados
- Verificable: cada sesión deja un registro sellado
- Agnóstico de modelo y de lenguaje (cualquier cosa que compile a un componente WASM)
- Nativo de OCI (despliega en una VM o en Kubernetes)

[Leer más >](https://murmur.nexus/blog/the-pharmakon-of-a-billion-capsules)

## Contribuir

- Firma tus commits (`git commit -s`) según el [DCO 1.1](https://developercertificate.org/).
- Los cambios en código de sandbox, capacidades o red reciben un escrutinio adicional.
- Lee [CONTRIBUTING.md](../.github/CONTRIBUTING.md) y únete a nosotros en [Discord](https://discord.gg/Y45yJv5rrC).

<br>
<p align="center">
  <img src="https://murmur-static.s3.eu-north-1.amazonaws.com/assets/murmur-logo-ascii-animated2.gif" alt="" width="100%">
</p>

## Cita

Si usas Murmur en trabajos académicos, por favor cítalo. El botón «Cite this repository» de GitHub lee [CITATION.cff](../CITATION.cff); el BibTeX es el siguiente. Pon en `version` la salida de `mur version` del binario que usaste:

```bibtex
@software{murmur,
  title  = {Murmur: an infrastructure layer for AI workloads},
  author = {{Murmur Contributors}},
  version = {0.16.0},
  year   = {2026},
  url    = {https://github.com/murmur-nexus/murmur},
  note   = {Apache License 2.0}
}
```

## Licencia

Murmur es de código abierto bajo la `Apache License 2.0`.
