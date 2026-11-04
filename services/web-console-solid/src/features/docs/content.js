// The documentation the console ships with.
//
// It is data, not JSX, so the search can read it and a test can prove every
// entry has a title, a category, and a body. A guide that lives beside the code
// is the only guide that stays true to it: changing a screen is a change here in
// the same commit.
//
// Block kinds:
//   p       a paragraph
//   h       a sub-heading
//   list    a bullet list
//   code    a copyable block with a title and a language
//   callout a note with a tone: info | warn | ok

export const CATEGORIES = [
  'Getting started',
  'Models',
  'Policies',
  'End users',
  'Administration',
];

export const DOCS = [
  {
    slug: 'getting-started',
    title: 'Getting started',
    category: 'Getting started',
    summary: 'What Nestbox is, what the six menu groups answer, and the first three things to do.',
    body: [
      { type: 'p', text: 'Nestbox runs AI agents in governed sandboxes. A sandbox has a policy that decides which destinations it may reach; the console shows what actually happens and lets an operator change the rule without leaving the screen.' },
      { type: 'h', text: 'The shape of the product' },
      { type: 'p', text: 'Provider → customer → data center → site → node → sandbox → end user. Every list is filtered by the data center chosen in the sidebar, so you always look at one tenant at a time.' },
      { type: 'h', text: 'The six menu groups' },
      { type: 'list', items: [
        'Overview answers “what is happening right now?”: home, agent situation, live traffic, live logs.',
        'Operate is the daily work: sandboxes, models, moves, persistent data, jobs.',
        'Setup is what you configure once: data centers and sites, nodes, images, providers, MCP, recipes, proxies.',
        'Security is what a sandbox may reach and who decided it: policies, content privacy, master control, usage.',
        'Administration is who may use the platform and what it runs on: users and roles, system containers, cluster health.',
        'Help is this page and the keyboard shortcuts.',
      ] },
      { type: 'h', text: 'First three things' },
      { type: 'list', items: [
        'Create a sandbox and open its Workbox.',
        'Watch its traffic for a minute; a blocked request is a policy gap, not a bug.',
        'Allow one destination from the finding, with a time limit, and watch it expire.',
      ] },
      { type: 'callout', tone: 'info', text: 'Ctrl/Cmd+K opens the command palette from anywhere. It jumps to a screen or a guide, and searches sandboxes, nodes, models and policies by name. The kinds and the state filter combine.' },
    ],
  },
  {
    slug: 'first-sandbox',
    title: 'Create your first sandbox',
    category: 'Getting started',
    summary: 'Pick an image, give the sandbox a policy, and open its desktop, terminal, or agent.',
    body: [
      { type: 'p', text: 'A sandbox is one container with one policy and one runtime. Create it from Operate → Sandboxes → New sandbox.' },
      { type: 'h', text: 'What the form asks for' },
      { type: 'list', items: [
        'A name and an image. Images are pinned by digest; “latest” is refused on purpose.',
        'A policy. A sandbox without one inherits the environment default, which may be stricter than you expect.',
        'Optional limits. They can be changed later; the node budget is the one that cannot be exceeded.',
      ] },
      { type: 'h', text: 'After it starts' },
      { type: 'list', items: [
        'Dashboard: state, limits, and the last events.',
        'Desktop and Terminal: an interactive session without leaving the console.',
        'Policies: what this sandbox may reach, and the windows currently open.',
        'Traffic and Logs: the live record, filtered to this sandbox.',
      ] },
    ],
  },
  {
    slug: 'fourfold-deepseek',
    title: 'Four-fold DeepSeek in ten minutes',
    category: 'Models',
    summary: 'Deploy one model to four nodes, then check that each node actually answers.',
    body: [
      { type: 'p', text: 'The recipe installs the same model on four nodes and stops when the first one fails to become ready. A reservation that never becomes an answer is the failure worth catching early.' },
      { type: 'h', text: 'Steps' },
      { type: 'list', items: [
        'Open Operate → Models and choose the node that has the memory for the model. The fit verdict is the server’s, not the console’s.',
        'Install once and wait for the state to move from reserving to ready.',
        'Repeat on the other three nodes, or use the bulk install action where the list offers it.',
        'Open each runtime panel and confirm tokens are flowing before you point traffic at the group.',
      ] },
      { type: 'h', text: 'What “ready” means' },
      { type: 'p', text: 'Ready means the runtime answered a health check after the memory reservation succeeded. It does not mean the model is fast on that node; watch its metrics for a minute before promising a latency.' },
      { type: 'callout', tone: 'warn', text: 'A node with a model installed but no free memory for a second copy will refuse the next install. The budget bar in Nodes shows the gap before you try.' },
    ],
  },
  {
    slug: 'twenty-nodes',
    title: 'Twenty nodes in five minutes',
    category: 'Models',
    summary: 'Bring up many nodes from one image and prove each one registered.',
    body: [
      { type: 'p', text: 'A node is a machine that runs sandboxes and models. Registering one is a token and a connection, not a manual configuration per host.' },
      { type: 'h', text: 'Steps' },
      { type: 'list', items: [
        'Generate a join token in Setup → Nodes.',
        'Start the node agent on each machine with that token. The token is single-use and expires; it is not a password.',
        'Watch Setup → Nodes until every machine reports a heartbeat and a budget.',
        'Open Cluster health to see the graph and the gateways each node talks to.',
      ] },
      { type: 'callout', tone: 'info', text: 'A node that connects but reports no GPU is still usable for CPU models. The fit column says so before you install anything.' },
    ],
  },
  {
    slug: 'policies',
    title: 'How a request is decided',
    category: 'Policies',
    summary: 'The order of checks between a sandbox and a destination, and why a block is a decision.',
    body: [
      { type: 'p', text: 'Every outbound request is evaluated in one place. The console never decides; it shows the decision the server made and offers the change that would alter it.' },
      { type: 'h', text: 'The order' },
      { type: 'list', items: [
        'The sandbox’s own rules, first. An explicit allow wins over an environment default.',
        'The environment policy, including DNS rules and destination rules.',
        'An open window, if one is active for that sandbox. A window is time-boxed and says who opened it and why.',
        'The default deny.',
      ] },
      { type: 'h', text: 'Reading a finding' },
      { type: 'p', text: 'A finding names the request, the rule that matched, and the exception that would allow it. “Allow for 15 minutes” creates a window; it does not edit the policy. A permanent change is a separate, reviewable action.' },
      { type: 'h', text: 'The shape of one rule' },
      { type: 'p', text: 'Every condition must match; a rule that needs two hosts is two rules. The narrowest rule that works is the one to write.' },
      { type: 'code', language: 'json', title: 'One host, one port', code: `{\n  "action": "allow",\n  "protocol": "tcp",\n  "matchers": [\n    { "kind": "host", "value": "api.github.com" },\n    { "kind": "port", "value": "443" }\n  ]\n}` },
      { type: 'callout', tone: 'warn', text: 'A rule that allows a host allows every port on it unless the rule names a port. Prefer the narrowest destination that works.' },
    ],
  },
  {
    slug: 'quick-allow',
    title: 'The fifteen-minute exception',
    category: 'Policies',
    summary: 'Unblock one destination for a short time, then let it expire by itself.',
    body: [
      { type: 'p', text: 'The most common operation is not a policy change. It is “let this one request through, now, and close the door again”.' },
      { type: 'h', text: 'From a finding' },
      { type: 'list', items: [
        'Open Live traffic and select the blocked request.',
        'Choose “Allow for 15 minutes”. The dialog shows the host and port that will be opened.',
        'The request is retried; the window appears in the sandbox’s Policies tab with a countdown.',
        'Cancel the window early when you are done. It expires on its own otherwise.',
      ] },
      { type: 'h', text: 'When not to use it' },
      { type: 'p', text: 'A window is for a person debugging a live problem. If a workflow needs the destination every day, write a rule and review it; a chain of windows is a policy that nobody can audit.' },
    ],
  },
  {
    slug: 'persistent-data',
    title: 'Persistent data and mounts',
    category: 'End users',
    summary: 'Keep a directory across sandbox restarts, and mount it read-only when that is all a task needs.',
    body: [
      { type: 'p', text: 'A persistent root outlives the sandbox that wrote it. Mount it read-write to continue work, read-only to hand data to a task that must not change it.' },
      { type: 'h', text: 'Rules of thumb' },
      { type: 'list', items: [
        'One root per project, not one per sandbox. A root shared by ten sandboxes is a tenancy decision, not a convenience.',
        'A read-only mount is the safe default for input data.',
        'A backup is a copy at a point in time; it is not a substitute for a second root.',
      ] },
      { type: 'callout', tone: 'warn', text: 'Deleting a root removes its mounts from every sandbox that used it. The dialog names the sandboxes before it deletes.' },
    ],
  },
  {
    slug: 'privacy',
    title: 'Content privacy',
    category: 'Administration',
    summary: 'What the content check looks for, what it stores, and who may read a chat.',
    body: [
      { type: 'p', text: 'The content check classifies prompts and answers for secrets, personal data, and unsafe content. It stores the decision and a redacted excerpt, not the whole conversation.' },
      { type: 'h', text: 'Who may read what' },
      { type: 'list', items: [
        'A sandbox owner sees their own turns and the findings on them.',
        'An operator sees findings across the environment, with the request reference.',
        'A chat body is readable only with the privacy permission; the audit log records every read.',
      ] },
      { type: 'h', text: 'An exception' },
      { type: 'p', text: 'An exception is scoped to one detector and one subject. It is reviewed like a policy change, because it weakens the check for everyone that subject talks to.' },
    ],
  },
  {
    slug: 'end-users',
    title: 'What an end user controls',
    category: 'End users',
    summary: 'The Workbox gives the person inside the sandbox the switches an admin would otherwise hold.',
    body: [
      { type: 'p', text: 'An end user signs in and lands on My sandboxes. They see their own sandboxes and nothing that belongs to the environment.' },
      { type: 'h', text: 'Inside the Workbox' },
      { type: 'list', items: [
        'Desktop and terminal: the interactive session, with clipboard and reconnect.',
        'Proxy mode and recording: what the sandbox routes through the egress proxy, and whether a session is recorded.',
        'Internet, DNS, and MCP: the runtime switches, shown with the policy that limits them.',
        'Volumes: which persistent roots are mounted, and whether a mount is read-only.',
      ] },
      { type: 'callout', tone: 'info', text: 'A switch that the policy forbids is shown disabled with the reason, not hidden. An absent control is indistinguishable from a broken one.' },
    ],
  },
  {
    slug: 'administration',
    title: 'Users, roles, and the audit trail',
    category: 'Administration',
    summary: 'The four roles, what each may do, and where every change is recorded.',
    body: [
      { type: 'p', text: 'Roles are cumulative: viewer, member, operator, admin. The API enforces them; the menu only hides what a role may not use.' },
      { type: 'list', items: [
        'Viewer: read-only across the environment.',
        'Member: everything inside their own sandboxes, nothing that belongs to the environment.',
        'Operator: sandboxes, nodes, models, policies across the environment.',
        'Admin: users, environment settings, and destructive operations.',
      ] },
      { type: 'h', text: 'The audit trail' },
      { type: 'p', text: 'A policy change, a window, a restart, and a chat read are audit events with an actor and a reason. The console’s Master control screen reads the same record.' },
      { type: 'callout', tone: 'warn', text: 'Removing a user does not delete their sandboxes. Reassign or delete them first; the dialog names what would be left ownerless.' },
    ],
  },
  {
    slug: 'troubleshooting',
    title: 'When something is blocked',
    category: 'Policies',
    summary: 'The three things to check before you change a rule.',
    body: [
      { type: 'list', items: [
        'Is the request actually leaving the sandbox? A local failure looks like a block in the agent log.',
        'Which rule matched? Open the finding; the server names it. Do not guess from the hostname.',
        'Is a window already open for a different port or protocol? A window is narrow on purpose.',
      ] },
      { type: 'callout', tone: 'info', text: 'If the finding says the request never reached the proxy, the answer is in the sandbox, not in the policy. Check the runtime log first.' },
    ],
  },
];
