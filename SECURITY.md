# Security policy

Report vulnerabilities privately to the repository owner before public disclosure.

Version 0.3.0 is a diagnostic and controlled package-management build. Native plugins run with the actual YaJarvis process permissions; the plugin cannot sandbox package managers or third-party package code.

The YAM adapter accepts only package identifiers selected from the configured registry. It uses the installed YAM CLI and configured signed registry, refuses unsuitable mounts, replacements, new dependencies, package updates and protected package mutation. Confirmed operations use a pinned version, without shell strings or force flags. Free-space checks are conservative estimates based on compressed archive size, not a strict unpacked-size quota. YAM does not guarantee rollback after every interruption. Do not terminate YaJarvis during an operation. In case of interruption, inspect YAM list/doctor and transaction status before retrying.

The manager's own journal is stored in the plugin data directory, capped at 512 KiB plus one rotated copy. System-log view filters for this plugin and YAM-related events; it does not display conversation transcripts. The journal must not contain credentials, tokens or passwords.

Entware mutation, external-storage migration, formatting, remounting and core modifications are disabled. The current Lite 2 USB mount has noexec and microSD is read-only, so neither is offered as an application install target.
