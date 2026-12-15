# murmur

![Version](https://img.shields.io/github/v/release/murmur-nexus/murmur?style=for-the-badge&color=0000FF)
![GitHub License](https://img.shields.io/github/license/murmur-nexus/murmur?style=for-the-badge&color=00F0D0)


**AI 工作负载的基础设施层。一次打包任意智能体,在任何机器上运行,可复现且相互隔离。**

[English](../README.md) · [简体中文](README.zh-CN.md) · [Español](README.es.md)

![murmur: your agent is a file](content/assets/img/murmur-header-agent-is-a-file.png)

[快速开始](#快速开始) · [工作原理](#工作原理) · [为什么选择 Murmur?](#为什么选择-murmur) · [文档](https://docs.murmur.nexus) · [官网](https://murmur.rs)

<br><p align="center">·</p>

在沙箱中运行智能体,再用密码学方式证明它做了什么。

Murmur 将你的智能体打包为单个胶囊(capsule):推理、工具、技能和配置全部声明在一份清单中。它运行在你自己的基础设施上,不会调用任何你未声明的外部服务。由于一切都是显式的,你可以读懂智能体的行为,锁定版本让每次运行保持一致,与团队共享以获得完全相同的环境,并确信它不会越出你所授予的权限。

## 快速开始

### 安装

macOS(Apple Silicon / Intel)和 Linux x86_64
```bash
curl -fsSL https://install.murmur.rs | sh
```

Linux 二进制文件需要 glibc 2.34 或更高版本(Debian 12+、Ubuntu 22.04+、RHEL 9+)。较旧的系统、其他平台或启用 AppArmor 的主机(Ubuntu 23.10+),请参阅[安装 mur](https://docs.murmur.nexus/getting-started/install/),或在满足 [BUILD.md](../BUILD.md) 所列前置条件后通过 `cargo install murmur-cli` 从源码构建。

## 工作原理

![](https://murmur-static.s3.eu-north-1.amazonaws.com/assets/mur-how-it-works-github.png)

### 创建清单

在 `murmur.yaml` 中声明胶囊:驱动(driver)、该驱动所连接的提供方,以及推理的运行方式。请先运行 `mur install -g murmur/driver-anthropic`,并将 `<VERSION>` 替换为它所安装的版本。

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

### 运行胶囊

在同一目录下,获取已声明的驱动并带着任务运行胶囊:

```bash
mur config set -g credentials.ANTHROPIC_API_KEY sk-ant-...
mur install
mur run --task "When I say Ping you say?" --output result.txt
```

`--output` 会把智能体的回答写入 `result.txt`,例如:

```bash
> cat result.txt
Pong!
```

想用订阅代替 API 密钥?请参阅[快速入门](https://docs.murmur.nexus/getting-started/quickstart/#want-to-use-a-subscription)。所有清单选项见[清单参考](https://docs.murmur.nexus/reference/manifest/)。

## 为什么选择 Murmur?

智能体框架会在你毫无察觉时发生变化,每个厂商都带来你不得不绕开的主张。Murmur 反其道而行:一份清单就是完整的契约,由你定义。如果你掌握领域知识,就应该同时掌握框架。

- 隔离的 WASM 沙箱胶囊,默认按能力授权
- 可复现、已锁定、带版本的制品
- 可验证:每个会话都会留下加密签封的记录
- 与模型无关、与语言无关(任何能编译为 WASM 组件的语言)
- 原生支持 OCI(可部署到虚拟机或 Kubernetes)

[了解更多 >](https://murmur.nexus/blog/the-pharmakon-of-a-billion-capsules)

## 参与贡献

- 按 [DCO 1.1](https://developercertificate.org/) 签署提交(`git commit -s`)。
- 涉及沙箱、能力或网络代码的更改会受到额外审查。
- 请阅读 [CONTRIBUTING.md](../.github/CONTRIBUTING.md),并加入 [Discord](https://discord.gg/Y45yJv5rrC) 社区。

<br>
<p align="center">
  <img src="https://murmur-static.s3.eu-north-1.amazonaws.com/assets/murmur-logo-ascii-animated2.gif" alt="" width="100%">
</p>

## 引用

如果你在学术工作中使用了 Murmur,请引用它。GitHub 的“Cite this repository”按钮读取 [CITATION.cff](../CITATION.cff);BibTeX 如下。请将 `version` 设为你所用二进制文件的 `mur version` 输出:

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

## 许可证

Murmur 基于 `Apache License 2.0` 开源。
