---
title: When something is blocked
slug: first-incident
tags: policies, incident, blocked, refused, decisions, diagnosis
anchors: [three-checks, when-the-request-never-left-the-sandbox, what-to-do-next]
---

# When something is blocked

A request that did not arrive is the first incident most operators meet. Read the decision the server made before you change a rule; the console never guesses, and neither should you.

## Three checks

1. **Did the request leave the sandbox?** Open the sandbox and its **Traffic** tab. Every request the proxy saw is listed there with the decision and the reason. No row for the destination means the failure happened inside the sandbox, not in the policy.
2. **Which rule matched?** On **Live traffic**, open **Show windows** → **Decisions**. Each row names the sandbox, the destination with its port, the channel, how often it was refused and, under *Why*, the reason the server gave. Do not infer the rule from the hostname.
3. **Is a window already open for that channel?** **Show windows** → **Windows** lists one card per channel with its countdown. A window covers a whole channel for one sandbox, not a single destination, so check before you open another one. A window for DNS does not open a connection, and a window for web and API egress does not open MCP.

## When the request never left the sandbox

If the sandbox's **Traffic** tab has no row for the destination, the answer is inside the sandbox. Open **Logs**: *agent* is what the agent printed, *sandbox* is the supervisor with every connection it allowed or refused, *gateway* is OpenShell managing it, and red lines are refusals and errors. A local failure — a name that does not resolve, a program that ignores the proxy variables, a certificate error — looks like a block in the agent's own output. Fix it there; a policy change would not have helped.

## What to do next

- **The destination is legitimate.** Open the channel for a short time (see [The fifteen-minute exception](/docs/quick-allow)), or write a rule and review it (see [Policies and the wizard](/docs/policies)).
- **It is not.** Leave the request refused and record why, so the next person does not open it again. Answering an alert is described in [Live logs and alerts](/docs/live-logs-and-alerts).
