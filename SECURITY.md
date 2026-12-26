# Security Policy

stui is a terminal UI that manages Syncthing through its REST API. It holds a
Syncthing API key, which gives full control of that Syncthing instance. It also
deletes files on your machine and previews files that other devices sent you.

## Supported versions

Only the latest release gets security fixes. Before you report an issue, please
check that it still happens in the
[latest release](https://github.com/corcoran/stui/releases/latest).

| Version | Supported |
| ------- | --------- |
| Latest release | :white_check_mark: |
| Older releases | :x: |

## Reporting a vulnerability

**Please do not report security vulnerabilities in public GitHub issues or pull
requests.** A public report exposes the flaw before a fix is available.

Use GitHub's private vulnerability reporting instead:

1. Go to the **Security** tab of this repository.
2. Click **Report a vulnerability**.
3. Describe the issue. Include the stui version (`stui --version`), your
   operating system and terminal, the Syncthing version, the steps to reproduce
   it, and the impact.

Only you and the maintainers can see the report.

Remove your API key from any config file, log or screenshot that you attach.
Debug logs can also contain folder and file names. If a file triggers the issue,
attach a small sample that contains no private data.

### What to expect

- The maintainer reads your report and acknowledges it.
- The maintainer tells you if it is in scope and how severe it is.
- If the maintainer confirms the vulnerability, a later release fixes it. The
  maintainer makes it public after users have had time to update, and credits you
  if you want.

One person maintains stui as a hobby project, so response times are best-effort.
Thank you for your patience and for reporting responsibly.

## Scope

In scope:

- Exposure of the Syncthing API key, for example in logs, error messages or
  requests to a host other than `base_url`.
- A file operation that reaches outside the selected item or its Syncthing
  folder, such as a delete that follows a crafted path or symlink.
- A synced file or file name that attacks stui or your terminal. Examples are
  code execution, terminal escape sequences that reach the terminal, and a
  preview (image, archive, gzip, ANSI art) that uses unbounded memory or CPU.
- Command injection through a file name or path that stui passes to
  `open_command`, `clipboard_command` or the editor.
- A flaw in the release workflows, the published archives or the Homebrew
  formula that lets someone change what users install.

Out of scope:

- Attacks that need access to your user account or a compromised machine.
  stui trusts its config file and runs the commands that are set there.
- Unsafe setup, such as a `config.yaml` that other users can read, or a
  `base_url` that uses plain `http://` across an untrusted network.
- Vulnerabilities in Syncthing itself. Report those to the
  [Syncthing project](https://syncthing.net/security/).
- Vulnerabilities in third-party dependencies that have no demonstrated impact on
  stui. Report those to the dependency's maintainers.
