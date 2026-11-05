// What an egress mode actually does, in one sentence, and the one switch out of
// "allow everything" that keeps the sandbox on its runtime.
//
// The sentence is read from the server's answer (`egress.mode` in the control
// summary, `egress_mode` in the control overview), never assumed: the server
// applies a default of `forward_proxy` when no row exists, so an absent value is
// spoken as that default. ADR 0053 makes the mode a per-request decision, and
// `policy_service::check` turns a mode that allows everything into an allow
// after the rules ran, which is why "nothing alerts" is a property of the mode
// and not of the rule set.
//
// Pure data and pure functions only, tested with `node --test egressMode.test.js`.

/** The mode the server applies when a sandbox has no egress row. */
export const DEFAULT_MODE = 'forward_proxy';

// How each mode decides, and whether the proxy reads the request. `runtime` is
// the class the mode needs, not a product name: an inspecting mode needs a
// container, a tunnelling mode can run on the gateway (fact "Runtime follows
// mode"). Two modes of the same class switch live; two of different classes
// rebuild the sandbox on the other runtime.
const EFFECT = {
  direct: {
    runtime: 'container',
    blocks: false,
    alerts: false,
    sentence: 'No proxy decides in this mode, so nothing is blocked and nothing alerts.',
  },
  forward_proxy: {
    runtime: 'gateway',
    blocks: true,
    alerts: true,
    sentence: 'Unknown destinations are refused and appear as alerts.',
  },
  transparent: {
    runtime: 'container',
    blocks: true,
    alerts: true,
    sentence: 'Requests are read, and unknown destinations are refused and appear as alerts.',
  },
  hybrid: {
    runtime: 'container',
    blocks: true,
    alerts: true,
    sentence: 'Agent chats are read; other unknown destinations are refused and appear as alerts.',
  },
  off_allow_all: {
    runtime: 'gateway',
    blocks: false,
    alerts: false,
    sentence: 'Nothing is blocked in this mode, so nothing alerts.',
  },
};

// The mode as the server names it, or the server's default when the answer has
// no mode yet (an older summary, or a sandbox nobody has asked about).
function normalize(mode) {
  return typeof mode === 'string' && EFFECT[mode] ? mode : DEFAULT_MODE;
}

/** Whether an actor may pick this mode without the server's default standing in. */
export function knownMode(mode) {
  return typeof mode === 'string' && Boolean(EFFECT[mode]);
}

/** What a mode does: its sentence, whether anything is blocked, and its runtime class. */
export function modeEffect(mode) {
  const name = normalize(mode);
  const effect = EFFECT[name];
  return {
    mode: name,
    known: knownMode(mode),
    blocks: effect.blocks,
    alerts: effect.alerts,
    runtime: effect.runtime,
    sentence: effect.sentence,
  };
}

/** Whether a switch between two modes also moves the sandbox to the other runtime. */
export function runtimeMoves(from, to) {
  return modeEffect(from).runtime !== modeEffect(to).runtime;
}

/** The plan a confirm dialog needs before a mode switch is sent. */
export function switchPlan(from, to) {
  const source = modeEffect(from);
  const target = modeEffect(to);
  const startsBlocking = !source.blocks && target.blocks;
  const stopsBlocking = source.blocks && !target.blocks;
  return {
    from: source.mode,
    to: target.mode,
    title: startsBlocking
      ? 'Start blocking unknown destinations?'
      : stopsBlocking
        ? 'Allow everything again?'
        : 'Change the proxy mode?',
    confirmLabel: startsBlocking
      ? 'Start blocking'
      : stopsBlocking
        ? 'Allow everything'
        : 'Change mode',
    sentence: target.sentence,
    runtimeMoves: runtimeMoves(from, to),
    runtimeNote: runtimeMoves(from, to)
      ? 'This also moves the sandbox to the other runtime: it is rebuilt, open terminals end, and anything outside its persistent folders is lost.'
      : 'The sandbox keeps its current runtime.',
  };
}

/**
 * The one switch that starts blocking without moving the sandbox to another
 * runtime, or `null` when the mode already blocks.
 *
 * Only `off_allow_all` opens every destination for a user; `direct` is an
 * administrator's mode and is not offered here. `forward_proxy` is the target
 * because it tunnels like `off_allow_all` does: both are the gateway class, so
 * the switch is live and records every destination instead of allowing it.
 *
 * `windows` is the number of evaluation windows open right now. A window keeps
 * allowing after the mode changes, so the plan says the switch ends them too;
 * otherwise "start blocking" would be a promise the windows break.
 */
export function blockingSwitch(mode, windows = 0) {
  if (normalize(mode) !== 'off_allow_all') return null;
  const plan = switchPlan('off_allow_all', 'forward_proxy');
  const count = Number.isInteger(windows) && windows > 0 ? windows : 0;
  if (count > 0) {
    plan.endsWindows = count;
    plan.sentence += ` This also ends ${count} open window${count === 1 ? '' : 's'} that allow traffic right now.`;
  }
  return plan;
}
