// A first-run card that names the four things a new operator does.
//
// It is a card, not a spotlight tour: a tour that measures elements breaks on a
// narrow window and on a screen that has not loaded its data yet. The card says
// the same steps, links to the screen each one lives on, and stays out of the
// way after it has been read.
//
// The "seen" flag is a display preference, so it is the one thing this file
// keeps in `localStorage`. Losing it shows the card again; it grants nothing.

import { For, Show, createSignal } from 'solid-js';

const KEY = 'nestbox.onboarded';

const STEPS = [
  {
    title: 'Add a node',
    body: 'A node is the machine sandboxes and models run on. Register one before you create a sandbox.',
    route: 'nodes',
    action: 'Open nodes',
  },
  {
    title: 'Create a sandbox',
    body: 'Pick an image and a policy. The sandbox inherits the environment default until you give it its own.',
    route: 'sandboxes',
    action: 'Open sandboxes',
  },
  {
    title: 'Watch the traffic',
    body: 'A blocked request is a decision, not a bug. Open the finding to see the rule that matched.',
    route: 'traffic',
    action: 'Open live traffic',
  },
  {
    title: 'Allow one thing, briefly',
    body: 'A window lets one destination through for a short time and closes itself. It does not edit the policy.',
    route: 'policies',
    action: 'Open policies',
  },
];

function seen() {
  try {
    return window.localStorage.getItem(KEY) === '1';
  } catch {
    return false;
  }
}

function remember() {
  try {
    window.localStorage.setItem(KEY, '1');
  } catch {
    /* a blocked storage only means the card returns next time */
  }
}

export default function Onboarding(props) {
  const [open, setOpen] = createSignal(!seen());
  const [step, setStep] = createSignal(0);

  function done() {
    remember();
    setOpen(false);
  }

  function go(route) {
    done();
    props.onOpen(route);
  }

  return (
    <Show when={open()}>
      <section class="onboarding" aria-label="Getting started">
        <div class="onboarding-head">
          <span class="onboarding-count">Step {step() + 1} of {STEPS.length}</span>
          <button class="secondary tiny" onClick={done}>Skip</button>
        </div>
        <h2>{STEPS[step()].title}</h2>
        <p class="muted">{STEPS[step()].body}</p>
        <div class="onboarding-actions">
          <button class="secondary" disabled={step() === 0} onClick={() => setStep(step() - 1)}>Back</button>
          <Show
            when={step() < STEPS.length - 1}
            fallback={<button class="primary" onClick={() => go(STEPS[step()].route)}>{STEPS[step()].action}</button>}
          >
            <button class="primary" onClick={() => setStep(step() + 1)}>Next</button>
          </Show>
        </div>
        <div class="onboarding-dots" aria-hidden="true">
          <For each={STEPS}>
            {(_, index) => <span classList={{ active: index() === step() }} />}
          </For>
        </div>
      </section>
    </Show>
  );
}
