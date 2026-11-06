// The add-gateway wizard: where it runs, its name and site, its network, then the exact
// line the machine runs. Nothing is written before Finish.
//
// The create endpoint answers 501 until the gateway package lands it. That answer is
// shown as "not built yet" with the reason, and the wizard stays on its review step with
// the fields still filled in: a save that did not happen must never look like one.

import { For, Show, createSignal } from 'solid-js';

import Wizard from '../../components/Wizard.jsx';
import { navigate, paths } from '../../routing.js';
import * as gatewaysApi from '../../api/gateways.js';
import {
  STEPS,
  WHERE,
  blankDraft,
  bodyFor,
  firstProblem,
  isNotBuilt,
  joinCommand,
  notBuiltText,
  reviewLines,
  validateStep,
} from './gatewayModel.js';

export default function GatewayWizard(props) {
  const [draft, setDraft] = createSignal(blankDraft());
  const [step, setStep] = createSignal('where');
  const [busy, setBusy] = createSignal(false);
  const [failure, setFailure] = createSignal(null);
  const [created, setCreated] = createSignal(null);

  const set = (key, value) => setDraft((current) => ({ ...current, [key]: value }));
  const origin = () => (typeof window === 'undefined' ? '' : window.location.origin);
  const siteName = () => (props.sites || []).find((site) => site.id === draft().siteId)?.name || '';

  /** The line the machine runs. A created gateway may bring its own, with the token in it. */
  function oneLiner() {
    const answer = created();
    if (answer?.join_command) return answer.join_command;
    return joinCommand({
      origin: origin(),
      token: answer?.join_token || answer?.token,
      where: draft().where,
      address: draft().address,
      sshUser: draft().sshUser,
    });
  }

  async function finish() {
    const problem = firstProblem(draft(), props.sites || []);
    if (problem) {
      setStep(problem.step);
      setFailure({ notBuilt: false, message: problem.message });
      return;
    }
    setBusy(true);
    setFailure(null);
    try {
      const answer = await gatewaysApi.create(bodyFor(draft()));
      setCreated(answer);
      props.onDone?.(answer);
    } catch (error) {
      setFailure(isNotBuilt(error)
        ? { notBuilt: true, message: notBuiltText() }
        : { notBuilt: false, message: error.message || 'The gateway could not be created.' });
    } finally {
      setBusy(false);
    }
  }

  return (
    <section class="gw-wizard-box" aria-label="Add a gateway">
      <div class="gw-wizard-head">
        <h2>Add a gateway</h2>
        <button type="button" class="ghost tiny" onClick={() => props.onClose?.()}>Close</button>
      </div>

      <Show when={created()} fallback={
        <Wizard
          steps={STEPS}
          step={step()}
          onStep={setStep}
          canNext={() => !validateStep(step(), draft(), props.sites || [])}
          onFinish={finish}
          finishLabel="Create gateway"
          busy={busy()}
        >
          <Show when={failure()}>
            <Show
              when={failure().notBuilt}
              fallback={<p class="error">{failure().message}</p>}
            >
              <div class="gw-not-built">
                <strong>Not built yet</strong>
                <p>{failure().message}</p>
              </div>
            </Show>
          </Show>

          <Show when={step() === 'where'}>
            <p class="muted">
              A gateway is a node whose job is to be the meeting point of other nodes. Choose
              how the machine gets there; the next steps are the same for all three.
            </p>
            <div class="gw-options" role="group" aria-label="Where the gateway runs">
              <For each={WHERE}>
                {(choice) => (
                  <button
                    type="button"
                    class="gw-option"
                    classList={{ on: draft().where === choice.id }}
                    aria-pressed={draft().where === choice.id}
                    onClick={() => set('where', choice.id)}
                  >
                    <strong>{choice.title}</strong>
                    <span>{choice.text}</span>
                  </button>
                )}
              </For>
            </div>
            <Show when={draft().where === 'connect'}>
              <div class="gw-grid">
                <label class="gw-field">
                  <span>Machine address</span>
                  <input
                    type="text"
                    value={draft().address}
                    placeholder="203.0.113.7"
                    onInput={(event) => set('address', event.currentTarget.value)}
                  />
                </label>
                <label class="gw-field">
                  <span>SSH user</span>
                  <input
                    type="text"
                    value={draft().sshUser}
                    onInput={(event) => set('sshUser', event.currentTarget.value)}
                  />
                </label>
              </div>
              <p class="muted small">
                The login is used once and is never stored. A machine behind NAT does not need
                an open port for this; the control plane reaches out.
              </p>
            </Show>
          </Show>

          <Show when={step() === 'name'}>
            <div class="gw-grid">
              <label class="gw-field">
                <span>Name</span>
                <input
                  type="text"
                  value={draft().name}
                  placeholder="berlin"
                  autocomplete="off"
                  onInput={(event) => set('name', event.currentTarget.value)}
                />
              </label>
              <label class="gw-field">
                <span>Site</span>
                <select
                  value={draft().siteId}
                  onChange={(event) => set('siteId', event.currentTarget.value)}
                >
                  <option value="">Choose a site</option>
                  <For each={props.sites || []}>
                    {(site) => <option value={site.id}>{site.name}</option>}
                  </For>
                </select>
              </label>
            </div>
            <p class="muted small">
              The name is the gateway's identity in URLs and in the peers file: lowercase
              letters, digits and dashes. The site says where it stands.
            </p>
            <Show when={(props.sites || []).length === 0}>
              <p class="warn-note">
                This data center has no site yet, so a gateway has nowhere to stand.{' '}
                <button type="button" class="link" onClick={() => navigate(paths.menu('tenants'))}>
                  Create a site first
                </button>
                .
              </p>
            </Show>
          </Show>

          <Show when={step() === 'network'}>
            <div class="gw-grid">
              <label class="gw-field">
                <span>Public endpoint (optional)</span>
                <input
                  type="text"
                  value={draft().endpoint}
                  placeholder="gw.example.com"
                  autocomplete="off"
                  onInput={(event) => set('endpoint', event.currentTarget.value)}
                />
              </label>
              <label class="gw-field">
                <span>WireGuard UDP port</span>
                <input
                  type="text"
                  inputmode="numeric"
                  value={draft().port}
                  onInput={(event) => set('port', event.currentTarget.value)}
                />
              </label>
            </div>
            <label class="gw-field">
              <span>LAN CIDRs behind it (optional)</span>
              <textarea
                rows="2"
                value={draft().lanCidrs}
                placeholder="192.168.10.0/24, 10.0.0.0/8"
                onInput={(event) => set('lanCidrs', event.currentTarget.value)}
              />
            </label>
            <p class="muted small">
              The gateway owns one /24 of its own; the control plane allocates it when the row
              is created, so it cannot collide with the next gateway. Leave the endpoint empty
              when the machine is behind NAT: it then dials the control plane, and no port has
              to be open. A LAN listed here is routed through the gateway for nodes that sit on
              it.
            </p>
            <p class="muted small">
              A LAN segment is trusted by the operator; the runner speaks plain HTTP with a
              bearer token on it. TLS is a separate decision.
            </p>
          </Show>

          <Show when={step() === 'review'}>
            <p class="eyebrow">Review</p>
            <p>This will make the following calls:</p>
            <ol class="gw-calls">
              <li><span class="mono">POST /network-gateways</span> — create the row and allocate its /24.</li>
            </ol>
            <ul class="gw-review">
              <For each={reviewLines(draft(), siteName())}>{(line) => <li>{line}</li>}</For>
            </ul>
            <p class="muted small">
              Then run this line as root on the machine. The token it carries is one-time and
              is issued with the gateway; it is what makes the machine this gateway and not a
              sandbox node.
            </p>
            <pre class="gw-one-liner mono" aria-label="The one line the gateway machine runs">{oneLiner()}</pre>
            <p class="muted small">
              A gateway runs no runner and no sandboxes. Its job is the tunnel, the routes and
              the peers of the nodes that choose it.
            </p>
          </Show>
        </Wizard>
      }>
        <div class="gw-created">
          <p class="eyebrow">Created</p>
          <h2>Gateway {draft().name}</h2>
          <p class="muted">
            Run this line as root on the machine. The token is one-time; a second run stops
            instead of making a second gateway.
          </p>
          <pre class="gw-one-liner mono">{oneLiner()}</pre>
          <div class="actions">
            <Show when={created()?.id}>
              <button type="button" class="primary" onClick={() => navigate(paths.gateway(created().id))}>
                Open the gateway
              </button>
            </Show>
            <button type="button" class="secondary" onClick={() => props.onClose?.()}>Done</button>
          </div>
        </div>
      </Show>
    </section>
  );
}
