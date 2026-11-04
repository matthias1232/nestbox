// A movable, zoomable frame around the topology graph.
//
// `TopologyGraph` draws a fixed column layout on purpose; this component adds
// what a large graph needs to stay readable without changing that layout: zoom,
// drag-to-pan, a reset, and a layer switch that hides the destination column
// when the question is only "what runs where".
//
// It knows nothing about gateways or sandboxes: nodes and edges arrive as props,
// exactly as they do for the graph itself.

import { Show, createMemo, createSignal } from 'solid-js';
import Segmented from './Segmented.jsx';
import TopologyGraph from './TopologyGraph.jsx';
import '../styles/topology-canvas.css';

const MIN_ZOOM = 0.5;
const MAX_ZOOM = 2;
const STEP = 0.15;

const LAYERS = [
  { value: 'all', label: 'All' },
  { value: 'placement', label: 'Placement' },
];

export default function TopologyCanvas(props) {
  const [zoom, setZoom] = createSignal(1);
  const [offset, setOffset] = createSignal({ x: 0, y: 0 });
  const [layer, setLayer] = createSignal('all');
  const [dragging, setDragging] = createSignal(false);
  let start = null;

  // "Placement" drops the destination column: an operator asking "what runs
  // where" does not need every host it talked to.
  const nodes = createMemo(() => {
    const all = props.nodes || [];
    return layer() === 'placement' ? all.filter((node) => node.kind !== 'destination') : all;
  });
  const edges = createMemo(() => {
    const ids = new Set(nodes().map((node) => node.id));
    return (props.edges || []).filter((edge) => ids.has(edge.from) && ids.has(edge.to));
  });

  function clamp(value) {
    return Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, value));
  }

  function reset() {
    setZoom(1);
    setOffset({ x: 0, y: 0 });
  }

  function onPointerDown(event) {
    // A click on a control or a node is a control, not a drag. Without this the
    // viewport captures the pointer and the node never receives its click.
    if (event.target.closest('button') || event.target.closest('[role="button"]')) return;
    setDragging(true);
    start = { x: event.clientX - offset().x, y: event.clientY - offset().y };
    event.currentTarget.setPointerCapture?.(event.pointerId);
  }

  function onPointerMove(event) {
    if (!dragging() || !start) return;
    setOffset({ x: event.clientX - start.x, y: event.clientY - start.y });
  }

  function onPointerUp(event) {
    setDragging(false);
    start = null;
    event.currentTarget.releasePointerCapture?.(event.pointerId);
  }

  return (
    <div class="topology-canvas">
      <div class="topology-toolbar">
        <Segmented options={LAYERS} value={layer()} onChange={setLayer} />
        <div class="topology-zoom">
          <button class="secondary tiny" aria-label="Zoom out" onClick={() => setZoom(clamp(zoom() - STEP))}>−</button>
          <span class="mono small">{Math.round(zoom() * 100)}%</span>
          <button class="secondary tiny" aria-label="Zoom in" onClick={() => setZoom(clamp(zoom() + STEP))}>+</button>
          <button class="secondary tiny" onClick={reset}>Reset</button>
        </div>
      </div>

      <div
        class="topology-viewport"
        classList={{ dragging: dragging() }}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerLeave={onPointerUp}
      >
        <div
          class="topology-transform"
          style={{ transform: `translate(${offset().x}px, ${offset().y}px) scale(${zoom()})` }}
        >
          <Show
            when={nodes().length > 0}
            fallback={<p class="muted small topology-empty">No nodes to draw yet.</p>}
          >
            <TopologyGraph
              nodes={nodes()}
              edges={edges()}
              onDestination={props.onDestination}
              onSelect={props.onSelect}
            />
          </Show>
        </div>
      </div>
    </div>
  );
}
