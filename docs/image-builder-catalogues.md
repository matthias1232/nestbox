# Image Builder: package catalogues and reusable capability templates

The Image Builder keeps a recipe as the source of truth for operating-system packages,
repositories and agent capabilities. The ISO renderer currently creates Ubuntu autoinstall media;
the distribution selection prepares the matching native package/repository configuration for its
image backend and prevents a recipe from silently pretending to have built a different OS.

## Live package catalogue

`GET /api/v1/builds/recipes/catalogue/?distribution=ubuntu&q=<query>` queries the controller's
native package tool (`apt-cache`, `dnf`, or `apk`) without a shell. Results are live: if the
matching package index is unavailable, the response explicitly says so rather than returning a
stale or invented list. Queries are validated before they are passed to a package manager.

## Private repositories and package verification

Recipes can include repository objects such as:

```json
{
  "name": "artgate",
  "url": "https://packages.example.invalid/apt",
  "suite": "stable",
  "components": "main",
  "key": "ASCII-armored public signing key",
  "enabled": true
}
```

At first boot, Nestbox writes APT keyrings or DNF repository/GPG configuration before it installs
`post_install_packages`. Private keys, tokens and passwords are deliberately omitted from the
downloadable manifest. Each selected post-image package is then checked with the native package
database; the first-boot log and self-check report show the verified result.

## Agent tools, MCP and templates

`agent_tools` and `mcp_servers` are shipped in `/etc/nestbox/agent-capabilities.json`. They are
available to preseeded agent packs as declarative assignments; a pack consumes only the entries it
supports. Build Templates collect repositories, post-image tools, MCP assignments and agent tools
for reuse. Mark a template as **default** to make it the organization default and **shared** to
offer it to other authorized operators. Apply a template via
`POST /api/v1/builds/recipes/{id}/apply-template/` with `{ "template": <id> }`.
