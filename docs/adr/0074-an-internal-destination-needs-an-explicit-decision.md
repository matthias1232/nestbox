# ADR 0074 — An internal destination needs an explicit decision

Status: Accepted
Date: 2026-11-06

## Context

A sandbox does not sit at the edge of the platform. `egress-proxy` runs on the
same Docker `control` network as `postgres` and `control-api`, a sandbox has a
loopback and a link-local address of its own, and `169.254.169.254` is the
metadata service. A rule that names one of those is not a website release; it is
an attempt to reach the platform's inside from inside.

A member holds `SandboxPolicy` (ADR 0038, `domain/auth.rs`), so a member can write
rules for their own sandbox, and the review of round 1 found that every one of
those destinations was accepted: `quick_allow::validate_quick_allow` tested
`localhost` and `10.0.0.5` as valid, `policy_service::validate_rule` had no floor
at all, and `*.com` — every `.com` in existence — was a legal quick allow.

The coordinator measured the reachability on the appliance on 2026-11-06: a
member's `POST /sandboxes/{id}/allow` for `postgres:5432` and `control-api:8000`
answered 200, but inside the OpenShell sandbox the platform's policy DNS refused
both names and `169.254.169.254` was unreachable. That is no P0 for the runtime
the member happened to get, but the Docker runtime resolves names at the proxy
after the decision, where nothing was left to say no. The rules must not be
creatable in the first place.

Two separate holes were in the same place: the rule *writers* had no floor, and
the *decider* had none either, so a rule compiled from a policy document (which
never passes `validate_rule`) or a rule written before this change could reach an
internal destination without anybody noticing.

## Decision

**One classifier, two gates, and an explicit per-host decision as the only way
through.**

### The classifier

`domain::destination` is the single place that says what "internal" means. It is
a pure classification of a name or address, with no DNS, so it cannot be
reordered or defeated by a resolver. It answers with one of:

| Class | Examples | Rule may name it |
|---|---|---|
| `Public` | `example.com`, `94.140.14.14` | everyone |
| `Private` | `10.90.92.30`, `192.168.55.50`, `172.16.4.2`, `100.64.1.1`, `fd00::1` | administrators only |
| `Loopback` | `localhost`, `127.0.0.1`, `::1`, `0.0.0.0` | nobody |
| `LinkLocal` | `169.254.169.254`, `fe80::1` | nobody |
| `Local` | `postgres`, `control-api`, `egress-proxy`, `*.internal`, `*.lan` | nobody |
| `TooBroad` | `*`, `*.com`, `*.example` | nobody |

A compose service name is a name without a dot; the public internet has none. A
name under `.internal`, `.local`, `.lan`, `.home`, `.home.arpa`, `.corp` or
`.intranet` is local by definition, whatever a resolver says today. A single-label
wildcard is a whole top-level domain and no single decision was ever about that.

### Gate 1: the rule writers

Every path that writes an allow rule runs `domain::destination::refuse_pattern`
with the caller's role: `policy_service::validate_rule` (and through it
`create_rule`, `allow_destination` and the approval of a draft made from an
event), and `quick_allow::validate_quick_allow`. A deny rule is exempt: naming
`postgres` in order to block it is the opposite of a hole.

**RFC 1918 stays possible for administrators.** A LAN model endpoint such as
`10.90.92.30` is a real destination that somebody has to release; the person who
runs the network is the one who decides about it. An operator writing a shared
policy document is *not* that person, and the classifier is applied to every
role below `Admin`.

### Gate 2: the decider

`policy_service::check` refuses a request whose host is not public unless the
compiled rule set contains an enabled allow rule that names **exactly** that host
and covers that request — no `*`, no suffix matcher, no CIDR prefix, matching
port and protocol. This is the gate for the paths that never reach gate 1: rules
compiled from a policy document, rules that already exist in the store, a
temporary window, and "allow everything" (`off_allow_all`).

The check runs after `decide` and after `allow_everything`, on purpose: switching
the proxy off is a statement about the internet, not about the control plane's
own database, and the refusal has to be able to say what it overrode. The
response is a `default_deny` whose explanation names the floor, and it is
recorded like every other decision, so the console shows the attempt.

**The platform's own rules do not pass through either gate.** The proxy hop
(`host.openshell.internal`, port 18087), the accounting proxy hop, provider
endpoints and attached MCP servers are compiled in `check` from the code and the
store, after the caller's rule has been validated, and `validate_rule` is never
called on them. They pass gate 2 because they name their host exactly. That is
deliberate: the floor asks whether a *person* wrote a decision about an internal
target, and the platform's own hops are not a person's decision. A test pins both
halves — the compiled hop is a host the floor would refuse as a user rule, and the
decider's exact-host exception accepts it. The sign-in rules the platform writes
for an agent's own identity provider (`login_rules::insert`) are the same kind of
write: a fixed vendor host list from the code, not a person's input.

### A public name that resolves inward

The decider does **not** resolve a public name and refuse it when the answer is
internal, and this is the reason:

- `CheckRequest` carries a name, never an address. The proxy resolves *after* the
  decision; there is no peer address at decision time to classify.
- Resolving inside `check` would be a **second, independent lookup**. The answer
  it gets is not the address the proxy connects to a moment later, so a name whose
  answer changes (DNS rebinding, a short TTL, a resolver that knows a different
  view) defeats the check — it would look like a control without being one.
- It would put a resolver in a **fail-closed** authorization path. Today a
  resolver problem makes one connection fail; with the lookup in `check` it would
  make every uncached decision depend on DNS, and the honest failure mode (refuse
  everything) is worse than the hole it closes.

What holds instead: a literal private, loopback or link-local address and every
syntactically internal name are refused by both gates, so the short path
(`postgres`, `10.0.0.5`, `localhost`) is closed, and on the OpenShell runtime the
policy DNS refuses a name no rule allows (measured live, see above). The remaining
window — a public name the proxy resolves into private space — is a **stated
limit** of this round, and the place that can close it is the proxy, which is the
only party that holds both the name and the resolved address: it must refuse a
private upstream after resolution, next to the identity work of R2-19.

### The expiry of a rule

Two smaller decisions belong here because they were found in the same package:

1. `expires_at` is written in the **same insert** as the rule. Writing the rule
   first and its deadline afterwards left a permanent rule behind when the process
   stopped in between (ADR 0060). The audit row of a quick allow remains a second
   transaction, but it can no longer turn "for fifteen minutes" into "forever".
2. The `rule.expired` audit row carries `actor_id: NULL`. `actor_id` references
   `users`, the nil id is not a row there, and the failed insert meant the rule
   was deleted and its expiry went unrecorded (A15). No user did it: the
   reconcile pass did, and `actor_label` says so.

## Alternatives rejected

- **Refuse RFC 1918 for every role.** Cheap, but it takes away the LAN model
  endpoint, which is a real deployment. The role gate keeps the capability where
  the responsibility is.
- **A migration with a creator column on `network_rules` and a role check in the
  decider.** It would close the pre-existing rows too, but the old rows have no
  creator: backfilling `NULL` would either silently disable an administrator's
  LAN rule or silently keep a member's, and both are worse than a stated limit.
  If a later round needs it, the column plus an audit-derived backfill is the
  route.
- **Validate policy documents instead of the decider.** Documents are compiled at
  decision time and may be edited by a role that is not the network owner; the
  decider's gate is the one that also covers rows that already exist.
- **Resolve names in `check`.** Rejected for the three reasons above.

## Consequences

- A member can no longer allow `postgres`, `control-api`, `egress-proxy`,
  `localhost`, a loopback or link-local address, a name under an internal suffix,
  a whole top-level domain, or a private address. The error names the class and,
  for RFC 1918, the way forward: ask an administrator.
- An administrator can allow a private address, but not the platform's own
  services. A LAN release is one exact host, never a site.
- "Allow the site" (ADR 0066) can never reach internal space, because the release
  is a wildcard and a wildcard does not name one host.
- A rule that names an internal host **exactly** and was written before this
  change still decides. It is visible in the rule list and in the `rule.*` audit
  trail; an operator who does not want it deletes it. Nothing is rewritten
  silently.
- The decider's gate is a `default_deny` with an explanation in the console, so an
  attempt on `postgres` becomes evidence instead of an invisible failure.

## What would invalidate this

- `CheckRequest` gaining the resolved peer address, or a proxy that refuses a
  private upstream after resolution: then the name-to-address window closes and
  the ADR's limit paragraph is obsolete.
- `network_rules` gaining a trustworthy creator, which would make the decider's
  exception a role check rather than "an exact host exists".
- A product decision that a shared policy document written by an operator may
  name RFC 1918: the floor would then move from `Admin` to `PolicyWrite` for that
  one path, and the ADR has to say so.
