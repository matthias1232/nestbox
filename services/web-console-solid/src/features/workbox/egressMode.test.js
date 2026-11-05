import test from 'node:test';
import assert from 'node:assert/strict';

import {
  DEFAULT_MODE,
  blockingSwitch,
  knownMode,
  modeEffect,
  runtimeMoves,
  switchPlan,
} from './egressMode.js';

test('every mode says in one sentence what it does', () => {
  assert.equal(
    modeEffect('off_allow_all').sentence,
    'Nothing is blocked in this mode, so nothing alerts.',
  );
  assert.equal(
    modeEffect('forward_proxy').sentence,
    'Unknown destinations are refused and appear as alerts.',
  );
  assert.match(modeEffect('transparent').sentence, /refused and appear as alerts/);
  assert.match(modeEffect('transparent').sentence, /read/);
  assert.match(modeEffect('hybrid').sentence, /refused and appear as alerts/);
  assert.match(modeEffect('direct').sentence, /nothing is blocked and nothing alerts/);
});

test('a mode that allows everything blocks nothing and alerts about nothing', () => {
  const effect = modeEffect('off_allow_all');
  assert.equal(effect.blocks, false);
  assert.equal(effect.alerts, false);
  assert.equal(effect.runtime, 'gateway');
});

test('the three rule modes block and alert', () => {
  for (const mode of ['forward_proxy', 'transparent', 'hybrid']) {
    const effect = modeEffect(mode);
    assert.equal(effect.blocks, true, mode);
    assert.equal(effect.alerts, true, mode);
  }
});

test('an unanswered mode is spoken as the server default', () => {
  const effect = modeEffect(undefined);
  assert.equal(effect.mode, DEFAULT_MODE);
  assert.equal(effect.known, false);
  assert.equal(effect.sentence, modeEffect(DEFAULT_MODE).sentence);
  assert.equal(knownMode(undefined), false);
  assert.equal(knownMode('forward_proxy'), true);
});

test('a switch inside one runtime class does not rebuild the sandbox', () => {
  assert.equal(runtimeMoves('off_allow_all', 'forward_proxy'), false);
  assert.equal(runtimeMoves('forward_proxy', 'off_allow_all'), false);
  assert.equal(runtimeMoves('transparent', 'hybrid'), false);
  assert.equal(runtimeMoves('hybrid', 'direct'), false);
});

test('a switch between classes says it rebuilds the sandbox', () => {
  assert.equal(runtimeMoves('forward_proxy', 'transparent'), true);
  assert.equal(runtimeMoves('transparent', 'forward_proxy'), true);
  assert.match(switchPlan('forward_proxy', 'transparent').runtimeNote, /rebuilt/);
  assert.equal(switchPlan('forward_proxy', 'transparent').runtimeMoves, true);
  assert.equal(switchPlan('forward_proxy', 'transparent').title, 'Change the proxy mode?');
});

test('starting to block keeps the runtime, and the dialog says so', () => {
  const plan = switchPlan('off_allow_all', 'forward_proxy');
  assert.equal(plan.to, 'forward_proxy');
  assert.equal(plan.title, 'Start blocking unknown destinations?');
  assert.equal(plan.confirmLabel, 'Start blocking');
  assert.equal(plan.runtimeMoves, false);
  assert.equal(plan.runtimeNote, 'The sandbox keeps its current runtime.');
  assert.equal(plan.sentence, 'Unknown destinations are refused and appear as alerts.');
});

test('going back to allow everything keeps the runtime too', () => {
  const plan = switchPlan('forward_proxy', 'off_allow_all');
  assert.equal(plan.to, 'off_allow_all');
  assert.equal(plan.title, 'Allow everything again?');
  assert.equal(plan.confirmLabel, 'Allow everything');
  assert.equal(plan.runtimeMoves, false);
  assert.equal(plan.sentence, 'Nothing is blocked in this mode, so nothing alerts.');
});

test('only allow-everything offers the blocking switch', () => {
  const plan = blockingSwitch('off_allow_all');
  assert.ok(plan);
  assert.equal(plan.to, 'forward_proxy');
  assert.equal(blockingSwitch('forward_proxy'), null);
  assert.equal(blockingSwitch('transparent'), null);
  assert.equal(blockingSwitch('hybrid'), null);
  assert.equal(blockingSwitch('direct'), null);
});

test('the blocking switch ends open windows too, and says how many', () => {
  const one = blockingSwitch('off_allow_all', 1);
  assert.match(one.sentence, /ends 1 open window that allow/);
  const many = blockingSwitch('off_allow_all', 3);
  assert.match(many.sentence, /ends 3 open windows that allow/);
  assert.equal(many.endsWindows, 3);
  assert.equal(blockingSwitch('off_allow_all', 0).endsWindows, undefined);
});
