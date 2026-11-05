FROM alpine:3.20

# tmux carries the console's terminal tabs, and python3 with graphify is the local
# knowledge-graph MCP server every agent image carries: the registry row
# (`graphify`, migration 0046) applies to every pack, and a stdio server runs
# inside the sandbox, so the command has to be on its PATH.
#
# No venv here, unlike the Debian images: Alpine's python3 does not mark itself
# externally managed (PEP 668), and the flag is passed anyway so a base image that
# does mark it later does not break the build. Every grammar the tool pulls in
# ships a musllinux wheel, so nothing compiles.
RUN apk add --no-cache git tmux python3 py3-pip

RUN python3 -m pip install --no-cache-dir --break-system-packages graphifyy==0.7.5 \
    && graphify --help >/dev/null

ENTRYPOINT ["sleep", "infinity"]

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
