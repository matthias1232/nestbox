---
title: The fifteen-minute exception
slug: quick-allow
tags: policies, allow, window, traffic, alerts, quick allow
anchors: [from-a-refused-request, what-a-window-is, end-it-early, when-not-to-use-it]
---

# The fifteen-minute exception

The most common operation is not a policy change. It is: let traffic through for a few minutes, now, and close the door again. The console does that with a *window*, and a window is wider than it looks.

## From a refused request

A refused destination appears on **Live traffic**, as an alert card and in the dock's *Alerts* tab. Every one of them offers the same short answers.

1. Open **Live traffic** in the sidebar menu. Refused destinations collect in the red lane above the table and, with **Show windows** → **Decisions**, one row per destination with its sandbox, channel, count and the reason the server gave.
2. Press **15 min** on the row or on the alert card. **30 min** and **60 min** sit next to it on the row; the card offers **15 min** and **1 h**.
3. The panel confirms with a notice naming the host and the channel; a card shows a short confirmation with **Undo**. The attempt is let through and that channel's alert goes away.

**Allow site** and **Draft rule** on the same card are the permanent answers; a window is not. Nothing in the policy changes when you open one.

## What a window is

A window belongs to one sandbox and one channel — web and API egress, DNS or MCP when it is opened from a refused destination, or every channel when the console cannot name one — and lasts for a fixed time. It stores the reason and the expiry.

It covers the whole channel, not only the destination that raised the alert. Open a window on web and API egress and every other host that sandbox asks for is let through too, until the window ends or you revoke it. That is why a window is measured in minutes and why the reason matters.

While it is open, the proxy still logs the traffic, so the connection still appears on **Live traffic** and in the logs.

## End it early

The window appears under **Show windows** → **Windows**, one card per channel with a countdown such as "open · 12 min". Press **Revoke** when you are done. The window ends at once and the next request is decided by the rules again.

## When not to use it

A window is for a person debugging a live problem. If a workflow needs the destination every day, write a rule and review it: **Draft rule** from the same row, or the wizard under **Policies**. A chain of windows is a policy nobody can audit.

## Related

- [Live logs and alerts](/docs/live-logs-and-alerts)
- [Policies and the wizard](/docs/policies)
