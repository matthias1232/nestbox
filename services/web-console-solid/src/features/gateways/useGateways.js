// Gateway state: the list with the numbers its rows need, and one gateway with its
// peers. No JSX here, so the page stays markup and these calls stay readable.
//
// The gateway row is small. The two things a row wants beyond it are the sites (a name
// instead of an id) and the node tunnels (the hub's peers, and a gateway's own uplink).
// Both come from endpoints that already answer; when one of them fails the page still
// shows the gateways and says which column is unknown, instead of failing as a whole.

import { createSignal } from 'solid-js';

import * as gatewaysApi from '../../api/gateways.js';
import * as nodesApi from '../../api/nodes.js';
import * as nodesConnect from '../../api/nodesConnect.js';
import * as tenancy from '../../api/tenancy.js';
import { asRows, isNotBuilt, peerTunnels } from './gatewayModel.js';

/**
 * The gateway list with sites and tunnels.
 *
 * `warnings` is a list of sentences about columns nobody could read; a gateway list that
 * cannot name its sites is still a list of gateways.
 */
export function useGateways() {
  const [items, setItems] = createSignal([]);
  const [sites, setSites] = createSignal([]);
  const [tunnels, setTunnels] = createSignal([]);
  const [loading, setLoading] = createSignal(false);
  const [loaded, setLoaded] = createSignal(false);
  const [error, setError] = createSignal(null);
  const [warnings, setWarnings] = createSignal([]);

  /** The site map the list uses to turn `site_id` into a name. */
  function byId() {
    const map = {};
    for (const site of sites()) map[site.id] = site;
    return map;
  }

  async function load() {
    setLoading(true);
    setError(null);
    setWarnings([]);
    const [gatewayAnswer, siteAnswer, tunnelAnswer, nodeAnswer] = await Promise.allSettled([
      gatewaysApi.list(),
      tenancy.sites(),
      nodesConnect.tunnels(),
      nodesApi.list(),
    ]);

    if (gatewayAnswer.status === 'fulfilled') {
      setItems(asRows(gatewayAnswer.value));
      setLoaded(true);
    } else {
      setError(gatewayAnswer.reason?.message || 'The gateway list could not be read.');
    }

    const notes = [];
    if (siteAnswer.status === 'fulfilled') setSites(asRows(siteAnswer.value));
    else notes.push('Site names are unavailable, so a row shows its site id.');
    if (tunnelAnswer.status === 'fulfilled') {
      const tunnels = Array.isArray(tunnelAnswer.value) ? tunnelAnswer.value : asRows(tunnelAnswer.value);
      // The control plane's own host is a row in the tunnel table but not a peer of the
      // hub, so it is taken out before the list counts or sums anything.
      const nodes = nodeAnswer.status === 'fulfilled' ? asRows(nodeAnswer.value) : [];
      setTunnels(peerTunnels(tunnels, nodes));
    } else {
      notes.push("Tunnel state and transfer are unavailable, so the hub's peers cannot be shown.");
    }
    setWarnings(notes);
    setLoading(false);
  }

  return { items, sites, tunnels, loading, loaded, error, warnings, byId, load };
}

/**
 * One gateway, its peers and the two reads that make them readable.
 *
 * Client profiles answer 501 until G08 lands them; that is kept as a note rather than an
 * error, because the rest of the page is not broken by a feature that is not built yet.
 */
export function useGatewayDetail(gatewayId) {
  const [gateway, setGateway] = createSignal(null);
  const [sites, setSites] = createSignal([]);
  const [tunnels, setTunnels] = createSignal([]);
  const [clientPeers, setClientPeers] = createSignal([]);
  const [clientNote, setClientNote] = createSignal(null);
  const [loading, setLoading] = createSignal(false);
  const [loaded, setLoaded] = createSignal(false);
  const [error, setError] = createSignal(null);
  const [warnings, setWarnings] = createSignal([]);
  const [saving, setSaving] = createSignal(false);

  /** Load the gateway and everything that describes it; one failure never hides a fact. */
  async function load() {
    const id = gatewayId();
    if (!id) return;
    setLoading(true);
    setError(null);
    setWarnings([]);
    setClientNote(null);
    const [detailAnswer, siteAnswer, tunnelAnswer, peerAnswer, nodeAnswer] = await Promise.allSettled([
      gatewaysApi.get(id),
      tenancy.sites(),
      nodesConnect.tunnels(),
      gatewaysApi.peers(id),
      nodesApi.list(),
    ]);

    if (detailAnswer.status === 'fulfilled') {
      setGateway(detailAnswer.value);
      setLoaded(true);
    } else {
      setError(detailAnswer.reason?.message || 'This gateway could not be read.');
    }

    const notes = [];
    if (siteAnswer.status === 'fulfilled') setSites(asRows(siteAnswer.value));
    else notes.push('The site name is unavailable.');
    if (tunnelAnswer.status === 'fulfilled') {
      const tunnels = Array.isArray(tunnelAnswer.value) ? tunnelAnswer.value : asRows(tunnelAnswer.value);
      const nodes = nodeAnswer.status === 'fulfilled' ? asRows(nodeAnswer.value) : [];
      setTunnels(peerTunnels(tunnels, nodes));
    } else {
      notes.push('Tunnel state is unavailable, so the peer table cannot show handshakes.');
    }
    setWarnings(notes);

    if (peerAnswer.status === 'fulfilled') {
      setClientPeers(asRows(peerAnswer.value));
      setClientNote(null);
    } else if (isNotBuilt(peerAnswer.reason)) {
      setClientPeers([]);
      setClientNote('Client profiles are not built yet. Node peers are listed above them once the gateway reports them.');
    } else {
      setClientPeers([]);
      setClientNote(peerAnswer.reason?.message || 'The client profiles could not be read.');
    }
    setLoading(false);
  }

  /** Save the endpoint, UDP port and LAN list. Refusals are returned, never assumed. */
  async function save(body) {
    const id = gatewayId();
    if (!id || saving()) return { ok: false, error: 'Nothing to save yet.' };
    setSaving(true);
    try {
      const updated = await gatewaysApi.update(id, body);
      setGateway(updated);
      return { ok: true, error: null };
    } catch (failure) {
      return { ok: false, error: failure };
    } finally {
      setSaving(false);
    }
  }

  return {
    gateway, sites, tunnels, clientPeers, clientNote,
    loading, loaded, error, warnings, saving,
    byId: () => {
      const map = {};
      for (const site of sites()) map[site.id] = site;
      return map;
    },
    load, save,
  };
}
