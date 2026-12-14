# Security policy

## Supported versions

Only the latest release and the current pre-release get security fixes. Update before you report: the app updates itself on macOS, and the newest builds are on the [releases page](https://github.com/FerranSuils/rscode/releases).

## Report a vulnerability

Report it privately through GitHub: [Report a vulnerability](https://github.com/FerranSuils/rscode/security/advisories/new). Do not open a public issue, pull request or discussion about it.

Include:

- the RSCode version (Help > About) and the operating system;
- what an attacker can do, and what they need first (a file or folder the user opens, an extension, a network position);
- the steps to reproduce it, with a minimal file, folder or extension if one is needed;
- the logs or crash report, if there is one.

You get an answer in the advisory. A fix is published with the advisory after a release contains it.

## Scope

In scope: the port's code in `native/` and `port/`, its patches to VS Code in `port/patches/`, the packaged app and its update feed, and problems in the extension host that the port's changes cause.

Out of scope: vulnerabilities in VS Code itself, which also affect VS Code 1.150.0. Report those to Microsoft: [VS Code security policy](https://github.com/microsoft/vscode/security/policy). Vulnerabilities in a third-party extension go to its author.
