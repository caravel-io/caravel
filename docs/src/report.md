# Run report

`caravel apply --report <path>` writes one JSON document per run, mode `0600`. It is the
payload the agent will later upload to the inventory. `schema_version` changes when a
change would break a consumer.

```json
{
  "schema_version": 1,
  "run_id": "3329257a-2236-490d-a372-31d2d2ff7ad6",
  "caravel_version": "0.1.0",
  "hostname": "web01",
  "manifest": "/home/caravel/site.cvl",
  "manifest_sha256": "518d769c...",
  "mode": "apply",
  "started_at": "2026-12-25T19:51:52.445Z",
  "finished_at": "2026-12-25T19:51:53.980Z",
  "duration_ms": 1535,
  "status": "changed",
  "error": null,
  "summary": { "total": 1, "unchanged": 0, "changed": 1, "would_change": 0, "failed": 0, "skipped": 0 },
  "resources": [
    {
      "type": "File",
      "name": "/etc/motd",
      "file": "site.cvl",
      "line": 3,
      "status": "changed",
      "changes": [{ "property": "content", "old": "<sha256>", "new": "<sha256>" }],
      "error": null,
      "started_at": "2026-12-25T19:51:52.448Z",
      "duration_ms": 2
    }
  ],
  "facts": { "os": { "id": "debian" } },
  "fact_warnings": [{ "fact": "hardware", "message": "no firmware information" }]
}
```

| Field | Values |
|---|---|
| `mode` | `apply`, `check` |
| `status` (run and resource) | `unchanged`, `changed`, `would_change`, `failed`; `skipped` for queued functions that did not run |
| `changes[].property` | `ensure`, `content`, `owner`, `group`, `mode`, `target`, `enable`, `daemon-reload`, `restart`, `reload`, `command` |
| `changes[].item` | Package name, for `Package` changes; absent otherwise |

- Every declaration that ran is listed, including unchanged ones, so a consumer can tell
  what a host manages.
- A declaration rejected before running (bad parameters, duplicate) is listed as `failed`.
- The run stops at the first failure; later declarations are absent.
- File content appears only as hashes, or `"(sensitive)"`.
- A resource's `name` is its command for `Exec` unless `name` is set. Errors include up
  to 2000 bytes each of a failed command's stderr and stdout. `sensitive` hides both.
- Each `restart()` or `reload()` call, direct or queued through `on_change`, is its own
  `Service` entry. A queued Lua function that did not run has type `Callback`.
- A run stopped by SIGINT or SIGTERM still writes a report, with status `failed`.
- A manifest error (syntax, undefined variable) sets `error` with `status: "failed"`.

`manifest` is the entrypoint and `manifest_sha256` hashes that file only, not the files it requires.
