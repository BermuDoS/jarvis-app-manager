# Security policy

Report vulnerabilities privately to the repository owner before public disclosure.

Version 0.2.0 is experimental, not ready for unattended production use. Native plugins run with the actual YaJarvis process permissions. The plugin cannot sandbox package managers or third-party package code.

The YAM adapter accepts registry package names only. It uses the installed YAM CLI and configured signed registry, refuses unsuitable mounts, replacements, new dependencies, package updates and protected package mutation. Confirmed operations use a pinned version, without shell strings or force flags. Free space is an estimate based on compressed size; no independent unpacked-size quota or automatic rollback is implemented. Do not terminate YaJarvis during an operation. In case of interruption, inspect YAM list/doctor and transaction status before retrying.

Entware mutation, external-storage migration, formatting, remounting and core modifications are disabled. The implementation is not certified on a real device for mutation yet.
