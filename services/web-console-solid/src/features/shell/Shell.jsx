// The frame: a fixed sidebar, a topbar, and a scrolling page area.
//
// `App.jsx` keeps the route state and the environment key; this component only
// lays the three regions out so every screen renders inside the same frame.

export default function Shell(props) {
  return (
    <div class="shell" classList={{ 'sidebar-open': props.sidebarOpen }}>
      {props.sidebar}
      {/* The off-canvas menu needs a way out that is not the menu itself. */}
      <button
        class="sidebar-backdrop"
        aria-label="Close the menu"
        onClick={props.onCloseSidebar}
      />
      <div class="shell-main">
        {props.topbar}
        <main class="shell-content">{props.children}</main>
      </div>
    </div>
  );
}
