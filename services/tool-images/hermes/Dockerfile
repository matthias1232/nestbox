# Hermes Agent on Ubuntu 24.04.
#
# The installer is pinned by the version it reports at build time rather than by
# a floating tag: the image tag `nestbox-hermes:local` is the pin the control
# plane records, and the build log holds the resolved version.
#
# The model default is baked in here so a freshly created sandbox answers a plain
# `hermes -z "..."` without an operator running `hermes setup` first. The
# endpoint and the credential are NOT baked in: both arrive as environment
# variables from the provider profile at container start, so a rotated key does
# not require an image rebuild (ADR 0005).

FROM ubuntu:24.04

ENV DEBIAN_FRONTEND=noninteractive

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates curl git python3 nodejs npm jq less procps htop ripgrep vim tmux \
        libatomic1 \
    && rm -rf /var/lib/apt/lists/*

# Graphify: the local knowledge-graph MCP server an agent can be given.
#
# Installed here rather than in the home at run time, so a sandbox starts with the
# command already on PATH and an offline sandbox still has it. A venv keeps it off
# the system Python (PEP 668), and the pin is deliberate: the tool reads a graph
# format, and a silent upgrade would change what the agent sees. The registry row
# (`graphify`, migration 0046) applies to every pack, so every agent image carries
# the command.
RUN apt-get update \
    && apt-get install -y --no-install-recommends python3-venv \
    && rm -rf /var/lib/apt/lists/* \
    && python3 -m venv /opt/graphify \
    && /opt/graphify/bin/pip install --no-cache-dir graphifyy==0.7.5 \
    && ln -sf /opt/graphify/bin/graphify /usr/local/bin/graphify \
    && graphify --help >/dev/null

# nestbox-sandbox-user: created here because the installs below run as it, and
# with the sandbox uid the gateway runs the workload as (10001). Creating it
# without a uid gives 1001, and a gateway sandbox then refuses to start: the
# image's working directory belongs to another user than the sandbox identity
# ("OCI WorkingDir is not usable by the sandbox identity").
#
# `--create-home` makes /home/nestbox owned by 10001:10001, and every later step
# in this file writes to it as that user. Nothing in the home is ever created by
# root, so no step has to hand the tree to the sandbox user afterwards — see the
# identity check at the end.
RUN groupadd --gid 10001 nestbox \
    && useradd --create-home --uid 10001 --gid 10001 --shell /bin/bash nestbox
USER nestbox
WORKDIR /home/nestbox

RUN curl -fsSL https://hermes-agent.nousresearch.com/install.sh | bash

# The installer puts the command in `~/.local/bin` and adds it to `~/.bashrc`,
# which a non-login shell never reads. Baked into the image PATH so that
# `docker exec <sandbox> hermes ...` works without a shell in between — which is
# exactly how the control plane and an operator call it.
#
# The launcher directory comes first for the same reason: once a sign-in mode is
# installed (ADR 0054), every process must start the agent through it, not only a
# login shell that sourced env.sh (R04).
ENV PATH=/home/nestbox/.nestbox/bin:/home/nestbox/.local/bin:${PATH}

# Pin the inference provider and model to what the appliance serves. A bare
# `hermes -z` otherwise falls back to the vendor's default model, which the local
# key is not allowed to use, and the failure looks like a broken agent rather
# than a wrong default.
RUN /home/nestbox/.local/bin/hermes config set model.default opencode-go-combo \
    && /home/nestbox/.local/bin/hermes config set model.provider openai \
    && /home/nestbox/.local/bin/hermes config check || true

# Hermes' MCP support lives in the `mcp` extra of its own pyproject
# (`mcp==2.3.0`), and the standalone installer does not pull it in. Without the
# package every `from mcp.client import streamable_http` fails at connect time,
# so a remote HTTP server is registered and then silently unusable. Installed
# into the interpreter Hermes itself runs on, at the version its pyproject pins.
RUN uv_bin="$(ls -d /home/nestbox/.hermes/tools/python-*/bin/python3 | head -1)" \
    && "$uv_bin" -m pip install --no-cache-dir --disable-pip-version-check "mcp==2.3.0" \
    && "$uv_bin" -c "from mcp.client import streamable_http; print('mcp http transport available')"

# The sandbox's own MCP hub, over HTTP on the sandbox network.
#
# The URL and the token are `${...}` references, resolved by Hermes at load time
# from the container's environment. That keeps the credential out of the image
# (ADR 0005) and out of a config file on disk, and it fails closed: a server
# whose variable is unset is skipped with a warning rather than called without a
# token. `NESTBOX_MCP_URL` has a default so only the token has to be provided.
#
# `nestbox-hub` is an ordinary MCP server to Hermes; the difference is that it
# lives on the sandbox network and is therefore reached through the egress proxy,
# which is what makes its calls visible (ADR 0026). The stdio servers a pack adds
# later run as child processes and stay invisible — that is documented, not
# hidden.
ENV NESTBOX_MCP_URL=http://mcp-hub:8080/mcp

RUN printf '%s\n' \
    '' \
    '# --- Nestbox: MCP servers -------------------------------------------------' \
    '# Added by the image. The token is a ${VAR} reference, never a literal.' \
    'mcp_servers:' \
    '  nestbox-hub:' \
    '    url: "${NESTBOX_MCP_URL}"' \
    '    headers:' \
    '      Authorization: "Bearer ${NESTBOX_MCP_TOKEN}"' \
    '    connect_timeout: 10' \
    '    timeout: 60' \
    >> /home/nestbox/.hermes/config.yaml \
    # Validate with Hermes' own parser rather than a second YAML library: a
    # malformed block makes `config get` exit non-zero and fails the build.
    && hermes config get mcp_servers.nestbox-hub.url >/dev/null \
    && hermes mcp list >/dev/null \
    && echo 'nestbox-hub is present and parses in ~/.hermes/config.yaml'

# Runs as the sandbox user, so it can only touch the user's own trust bundle and
# profile. The egress proxy's CA is generated at deploy time (it cannot be baked
# into an image that must also work without one), so it is installed here when
# the file is present and skipped when it is not.
COPY --chown=10001:10001 entrypoint.sh /home/nestbox/entrypoint.sh
RUN chmod 0755 /home/nestbox/entrypoint.sh

# A sandbox is a long-lived container, not a one-shot command.
ENTRYPOINT ["/home/nestbox/entrypoint.sh"]
CMD ["sleep", "infinity"]

# nestbox-sandbox-user: the sandbox does not run as root.
#
# A gateway (OpenShell) sandbox refuses to start when its working directory
# belongs to another user than the sandbox identity, and an agent that signs in
# on a root account has the whole container to damage.
#
# The account already exists (see above), so this step *checks* the identity
# instead of skipping when one is present: a `|| useradd -u 10001` guard hides an
# account created earlier with another uid, which is how this image shipped a
# uid 1001 sandbox user and no sandbox of it could start.
USER root
RUN test "$(id -u nestbox)" = "10001" \
    || { echo "nestbox must be uid 10001: a gateway sandbox runs the workload as 10001 and refuses a working directory owned by another user" >&2; exit 1; }
# Only the working directory is created here; `/home/nestbox` already belongs to
# 10001 because `--create-home` made it and every write into it ran as that user.
# There is deliberately no `chown -R /home/nestbox`: after the Hermes install and
# its uv-managed interpreter the home holds tens of thousands of files, and
# walking and re-owning them stalled this build until it was killed. A chown is
# only correct where root wrote a file, and nothing does (the entrypoint arrives
# with `COPY --chown=10001:10001`).
RUN install -d -o 10001 -g 10001 /workspace
USER nestbox
WORKDIR /workspace
