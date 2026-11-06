-- 0099_gateway_attach_rules — a gateway's LAN address is about its LAN, not its uplink.
--
-- 0093 tied `nodes.lan_address` to `attach = 'lan'`, which is right for a node: an address on a
-- gateway LAN only means something when the node has no tunnel. A gateway is the other case. Its
-- uplink to the control plane is a WireGuard tunnel (`attach = 'wireguard'`), and at the same time
-- it is `.1`-style router of a LAN of its own: its own nodes route `10.77.0.1/32` through that
-- address, and a LAN-attached node's runner accepts port 9000 from it alone (ADR 0072, section 3).
-- The constraint therefore allows the address on a gateway whatever its uplink attachment is.
--
-- The gateway detects the address on its LAN interface and reports it with its status push
-- (`x-nestbox-lan-address`), so an operator does not have to type a value the machine knows.

ALTER TABLE nodes DROP CONSTRAINT IF EXISTS nodes_lan_address_needs_lan;
ALTER TABLE nodes ADD CONSTRAINT nodes_lan_address_needs_lan
    CHECK (lan_address IS NULL OR attach = 'lan' OR role = 'gateway');

COMMENT ON COLUMN nodes.lan_address IS
  'The node address on its gateway LAN when attach = lan, or the gateway address in its own LAN when role = gateway.';
