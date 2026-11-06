# The WireGuard hub of an overlay (ADR 0047, ADR 0072). One small container on the host network:
# it owns one `nb-hub` interface, applies the peer list it is given, keeps nodes of different data
# centers and of the same gateway from reaching each other, and forwards what the design allows.
#
# The same image runs in two roles. On the appliance it is the hub every joined node dials and it
# hands the appliance's shared services to the overlay. On a network gateway it is that gateway's
# own hub for its nodes: no relay, only routing, and no shared service of its own.
#
# Debian rather than Alpine on purpose: the host's Docker uses the nftables iptables front end,
# and a hub that writes rules through the legacy one would put them where nothing reads them.
# `mawk` is named explicitly because the health answer parses a `wg show` dump with it; the
# base image happens to carry it, and this image does not depend on that.
FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends wireguard-tools iproute2 iptables socat procps mawk \
 && rm -rf /var/lib/apt/lists/*
COPY entrypoint.sh /entrypoint.sh
RUN chmod 0755 /entrypoint.sh
ENTRYPOINT ["/entrypoint.sh"]
