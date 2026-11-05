FROM node:24-bookworm-slim
RUN npm install --global openclaw@latest

# tmux carries the console's terminal tabs, and python3 with graphify is the local
# knowledge-graph MCP server every agent image carries: the registry row
# (`graphify`, migration 0046) applies to every pack, and a stdio server runs
# inside the sandbox, so the command has to be on its PATH.
#
# A venv keeps graphify off the system Python (PEP 668), and the pin is deliberate:
# the tool reads a graph format, and a silent upgrade would change what the agent
# sees.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates python3 python3-venv tmux \
    && rm -rf /var/lib/apt/lists/* \
    && python3 -m venv /opt/graphify \
    && /opt/graphify/bin/pip install --no-cache-dir graphifyy==0.7.5 \
    && ln -sf /opt/graphify/bin/graphify /usr/local/bin/graphify \
    && graphify --help >/dev/null
CMD ["openclaw", "gateway", "--listen", "0.0.0.0:8080"]

# nestbox-sandbox-user: the sandbox does not run as root.
#
# A gateway (OpenShell) sandbox refuses to start when its working directory
# belongs to another user than the sandbox identity, and an agent that signs in
# on a root account has the whole container to damage. The user is added here,
# after every install step, so the image layers above stay cached.
# The steps below need root to create the account, whatever the base image left set.
USER root
RUN id -u nestbox >/dev/null 2>&1 || useradd -m -d /home/nestbox -u 10001 -s /bin/bash nestbox \
 && install -d -o nestbox -g nestbox /workspace /home/nestbox \
 && chown -R nestbox /workspace /home/nestbox
USER nestbox
WORKDIR /workspace
