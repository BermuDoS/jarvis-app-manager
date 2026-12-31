# Architecture

## Runtime boundary

Standalone ARM64 process using the documented YaJarvis Rust Plugin SDK, protocol v1. The host owns authentication; the plugin exposes no LLM tool or network endpoint for package mutations. Stdout carries framed RPC only. API 2 is not required for this workflow.

## Modules

- `storage`: mount inventory, deepest-mount resolution, read-only/noexec and filesystem policy, estimated budget.
- `backends`: fixed-path discovery, including the deployed YAM wrapper.
- `yam`: typed plan, validated inventory, signed registry CLI, controlled install/remove and postcondition checks. Entware inspection is read-only.
- `main`: panel action workflow, serialized background jobs, expiring single-use confirmation, selected storage and status.

## Mutation policy (experimental)

The real adapter is scoped to the existing Plum installation: `/data/yam/bin/yam`, profile `plum`, existing state database, configured HTTPS registry `official`. No shell invocation, local archive paths, arbitrary commands, force options, registry edits, mount changes or changes to the Jarvis core.

1. Validate namespace/name and deny protected packages.
2. Resolve canonical YAM root, deepest mount, filesystem and flags. Explicit storage selection must match the actual backend mount.
3. Validate installed inventory and run doctor.
4. For install: inspect registry plan, ensure dependencies need no changes, verify index shape and artifact size/hash metadata, reject replacement manifests and existing-package upgrades, check estimated budget.
5. Present plan, then require explicit confirmation; re-resolve and compare complete plan and inventory before invoking YAM with pinned version. For removal, YAM performs dependency checks without force flags.
6. Verify exact expected package inventory and run doctor after success. CLI failures or ambiguous postconditions are reported, not automatically repaired.

CLI output is bounded and status is capped for the panel API. Backend calls run in a background task to avoid the 21-second action timeout. Timeout, power loss or host restart may leave YAM transaction state: check list and doctor before any retry. The current module has no persistent operation journal, snapshot or automatic rollback. Plans are in-memory and expire after five minutes. The host may stop the process independently.

YAM itself verifies the signed registry indices and downloaded archive SHA-256; our preflight does not independently verify bytes or enforce an unpacked-size quota. Budget = archive size × 8 + 16 MiB; this is only an estimate. Third-party packages still require trust in the configured registry. YAM's graph is not fully atomic. The signed index may change between requests; pinning and rechecking reduce but do not eliminate this race.

External install, migration, Entware mutation, multi-platform contracts, self-update and rollback are deferred. Do not deploy to production until a real device install/remove and interruption scenario have been verified.
