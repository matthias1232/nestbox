# Node runtime integration

The Node Agent is deliberately headless. It owns no Nestbox web UI and only initiates outbound
connections to the Master.

## Components

- `scripts/node-agent.py`: enrolls once, sends authenticated heartbeats, syncs assigned sandbox
  configuration, forwards telemetry spool entries and claims only whitelisted node commands.
- `scripts/record-network-event.py`: adapter for CoreDNS/dnsmasq, Envoy/firewall or OpenShell log
  hooks. It normalizes metadata into `/var/lib/nestbox/telemetry.ndjson`; it refuses invalid ports
  and strips body/credential keys before the Node Agent forwards the record.
- `scripts/telemetry-event.sh`: minimal shell producer for controlled service scripts.

## Example DNS event

```bash
printf '%s' '{"component":"coredns","category":"dns","outcome":"resolved","host":"api.example.com","message":"DNS answer returned"}' \
  | sudo NESTBOX_TELEMETRY_SPOOL=/var/lib/nestbox/telemetry.ndjson python3 /opt/nestbox/scripts/record-network-event.py
```

## Example strict firewall decision

```bash
printf '%s' '{"component":"envoy","category":"policy","outcome":"default_deny","host":"api.example.com","port":443,"protocol":"https","message":"No policy rule matched"}' \
  | sudo python3 /opt/nestbox/scripts/record-network-event.py
```

The Master turns these into attributed events. It shows the DNS/proxy/firewall feature, active
sandbox/feature mode, policy/version/rule when known, and whether a strict decision was blocked,
would block, observed or allowed.
