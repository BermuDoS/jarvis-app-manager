# Architecture

## Runtime boundary

The plugin is a standalone ARM64 executable loaded by YaJarvis through the documented Rust Plugin API. The executable communicates with the host using the SDK's framed JSON protocol; stdout is reserved for RPC and diagnostics must go to stderr.

The first implementation uses protocol v1 because it does not need callbacks into the host. Moving to protocol v2 requires a concrete host callback use case and a corresponding permission review.

## Module boundaries

- `storage`: read-only Linux mount inventory and filesystem capacity.
- `backends`: detect known package-manager executables without invoking them.
- `policy` (future): centralized path, mount, free-space and permission checks.
- `yam` (future): adapter for the verified YAM CLI contract.
- `entware` (future): adapter for the verified `opkg` CLI contract.
- `processes` (future): bounded process lifecycle and log access.
- `updater` (future): staged self-update and rollback.

Modules return structured results. The UI layer must not execute shell strings or accept arbitrary executable paths from settings.

## Installation safety gates

No package write operation is enabled until all of these are true:

1. Target path is an actual mount point, canonicalized and contained in an approved storage root.
2. Filesystem is writable and not mounted `noexec` when executable files are involved.
3. Free space includes package size, unpacked size, rollback copy and a fixed reserve.
4. Backend executable and supported CLI version are verified.
5. Package metadata and checksum are validated before extraction.
6. Extraction rejects absolute paths, `..`, symlinks, duplicate entries and size bombs.
7. Changes are staged, verified, then atomically activated where the filesystem permits it.
8. A failed activation restores the prior state and leaves a diagnostic record.

## Upgrade compatibility

The plugin is independently packaged. Its configuration and state belong in the plugin data directory supplied by YaJarvis, not in the application installation directory. The plugin declares a minimum core version and must fail closed when a required API is unavailable. The release workflow will build and validate the package before publishing it.
