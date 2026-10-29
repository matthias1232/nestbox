# Data Privacy and pre-egress DLP

Nestbox evaluates content locally **before** a sandbox proxy connects to an external model or uploads a document. It supports passwords and API keys, people and contact information, IPs and hostnames, financial data, IBANs, payment cards, national identifiers and phone numbers.

## Enforcement contract

The local sandbox proxy must invoke `scripts/privacy-egress-hook.py` synchronously for every `agent_to_cloud` request. Send a JSON object such as:

```json
{"sandbox":"research","gateway":"local-gateway","correlation_id":"req-123","direction":"agent_to_cloud","destination":"api.provider.example","content":"..."}
```

The hook prints a decision. It exits `0` only when `permitted` is true and exits `42` otherwise. A proxy must use `cloud_content` as the outbound content, never its original request body. On a controller/network failure the hook fails closed. `NodeRuntimeConfigView` publishes the required policy metadata to authenticated node agents.

For PDF, Office and spreadsheet uploads, extract text **locally** first and call `/api/v1/privacy/inspect/document/`; the original file is not retained by the controller. A blocked upload can be locally transformed or manually corrected, then scanned again before any retry.

## Evidence and review

Operators can inspect redacted Chat Traces and Privacy Incidents by sandbox, gateway, destination and correlation ID. Evidence shows masked values, detector category, decision, pseudonym/token and whether the cloud received transformed data. Original chats, passwords, API keys and source files are not persisted.

Policies offer `block`, `redact`, `replace` and `allow` per detector. Replacements are deterministic within an input, preserving useful references without disclosing the source. Time-bounded allowlist entries are restricted to non-secret categories; passwords, keys, IBANs, card numbers and national IDs cannot be allowlisted.

Run `python controlplane/manage.py purge_privacy_evidence` on a scheduler. It applies each sandbox's retention setting, then the organisational baseline to uncovered sandboxes.
