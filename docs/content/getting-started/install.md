# Install mur

`mur` runs on macOS (Apple Silicon and Intel) and on Linux (x86_64). Install it with one command:

```bash
curl -fsSL https://install.murmur.rs | sh
```

Then check that it works:

```bash
mur --version
```

If your terminal answers `command not found`, run the `export PATH=...` line the installer printed,
and add it to your shell profile to keep it.

Next, run your first agent with the [Quickstart](quickstart.md).

!!! tip "If a capsule refuses to start on Linux"
    Run `mur doctor` in your project folder. It names what is wrong and prints the command that
    fixes it.
