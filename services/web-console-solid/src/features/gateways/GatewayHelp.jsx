// The short "how to use this" note on a gateway: the three ways a node attaches, and a
// drawing of all three in one picture.
//
// It is text and inline SVG only, because the console has no icon or chart library and a
// decision as basic as "who dials whom" should not need one.

const PATTERNS = [
  {
    title: 'LAN attach',
    text: 'The node has no tunnel. It stands in this gateway\'s LAN, the gateway forwards to the control plane, and the runner is bound to the node\'s LAN address.',
  },
  {
    title: 'The node dials',
    text: 'The node writes the endpoint and the keepalive. It works behind NAT and needs no open port, because the connection starts on the node.',
  },
  {
    title: 'The gateway dials',
    text: 'The gateway writes the endpoint and the keepalive. The node needs one open UDP port, and the gateway reaches it from here.',
  },
];

export default function GatewayHelp() {
  return (
    <section class="gw-help">
      <h2>How to use this</h2>
      <p class="muted">
        A gateway is where its nodes come together. A node reaches it in one of three ways;
        the control plane reaches the node through the gateway it chose.
      </p>
      <div class="gw-help-grid">
        <figure class="gw-drawing">
          <svg viewBox="0 0 720 250" role="img" aria-label="The control plane on the left, a gateway in the middle, and three nodes on the right: one attached by LAN with no tunnel, one that dials the gateway, and one the gateway dials.">
            <defs>
              <marker
                id="gw-arrow"
                viewBox="0 0 10 10"
                refX="9"
                refY="5"
                markerWidth="6"
                markerHeight="6"
                orient="auto-start-reverse"
              >
                <path d="M 0 0 L 10 5 L 0 10 z" class="gw-arrow-head" />
              </marker>
            </defs>

            <rect x="12" y="92" width="150" height="66" class="gw-svg-box" />
            <text x="24" y="118" class="gw-svg-title">control plane</text>
            <text x="24" y="138" class="gw-svg-label">hub · 10.77.0.1</text>

            <path d="M 162 125 L 248 125" class="gw-svg-link" marker-end="url(#gw-arrow)" />
            <text x="168" y="116" class="gw-svg-label">WireGuard</text>

            <rect x="250" y="92" width="160" height="66" class="gw-svg-box gw-svg-gateway" />
            <text x="262" y="118" class="gw-svg-title">gateway</text>
            <text x="262" y="138" class="gw-svg-label">its own /24</text>

            <path d="M 410 108 C 460 80 470 42 520 42" class="gw-svg-lan" />
            <rect x="520" y="18" width="186" height="48" class="gw-svg-box" />
            <text x="532" y="38" class="gw-svg-title">node · LAN</text>
            <text x="532" y="56" class="gw-svg-label">no tunnel</text>

            <path d="M 520 125 L 414 125" class="gw-svg-link" marker-end="url(#gw-arrow)" />
            <rect x="520" y="101" width="186" height="48" class="gw-svg-box" />
            <text x="532" y="121" class="gw-svg-title">node · WireGuard</text>
            <text x="532" y="139" class="gw-svg-label">node dials · behind NAT</text>

            <path d="M 410 142 C 460 170 470 208 520 208" class="gw-svg-link" marker-end="url(#gw-arrow)" />
            <rect x="520" y="184" width="186" height="48" class="gw-svg-box" />
            <text x="532" y="204" class="gw-svg-title">node · WireGuard</text>
            <text x="532" y="222" class="gw-svg-label">gateway dials · UDP open</text>
          </svg>
          <figcaption class="muted small">
            Every node keeps one address the control plane reaches it on. A gateway is the hop
            for the nodes that choose it; nothing between two gateways is routed.
          </figcaption>
        </figure>

        <ul class="gw-patterns">
          {PATTERNS.map((pattern) => (
            <li>
              <strong>{pattern.title}</strong>
              <span>{pattern.text}</span>
            </li>
          ))}
        </ul>
      </div>
    </section>
  );
}
