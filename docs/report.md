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
  "summary": { "total": 1, "unchanged": 0, "changed": 1, "would_change": 0, "failed": 0 },
  "resources": [
    {
      "type": "File",
      "name": "/etc/motd",
      "line": 3,
      "status": "changed",
      "changes": [{ "property": "content", "old": "<sha256>", "new": "<sha256>" }],
      "error": null,
      "started_at": "2026-12-25T19:51:52.448Z",
      "duration_ms": 2
    }
  ],
  "facts": { "os": { "id": "debian" } }
}
```

| Field | Values |
|---|---|
| `mode` | `apply`, `check` |
| `status` (run and resource) | `unchanged`, `changed`, `would_change`, `failed` |
| `changes[].property` | `ensure`, `content`, `owner`, `group`, `mode`, `enable`, `command` |

- Every declaration that ran is listed, including unchanged ones, so a consumer can tell
  what a host manages.
- A declaration rejected before running (bad parameters, duplicate) is listed as `failed`.
- The run stops at the first failure; later declarations are absent.
- File content appears only as hashes. Command strings and up to 2000 bytes of a failed
  command's stderr are included, so they must not contain secrets.
- A manifest error (syntax, undefined variable) sets `error` with `status: "failed"`.
