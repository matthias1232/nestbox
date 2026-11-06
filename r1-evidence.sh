#!/bin/sh
set -u
T=$(sudo -n cat /opt/nestbox/site/deploy/secrets/control-api-token | tr -d '\n')
E=00000000-0000-0000-0000-000000000002
B=http://127.0.0.1:8080
D="sudo -n docker"
mkdir -p /tmp/r1-evidence
cd /opt/nestbox/site || exit 1
run() {
  name=$1; shift
  echo "=== $name"
  timeout 900 python3 -u "$@" > "/tmp/r1-evidence/$name.log" 2>&1
  echo "$name exit=$?"
}
run control-center deploy/scripts/acceptance-control-center.py --base $B --token "$T" --environment $E
run egress-desktop-01 deploy/scripts/acceptance-egress.py --base $B --token "$T" --environment $E --sandbox desktop-01 --docker "$D"
run egress-desktop-os deploy/scripts/acceptance-egress.py --base $B --token "$T" --environment $E --sandbox desktop-os --docker "$D"
run agent-mode deploy/scripts/acceptance-agent-mode.py --base $B --token "$T" --environment $E --sandbox claude-01 --docker "$D"
run model-cluster deploy/scripts/acceptance-model-cluster.py --base $B --token "$T" --environment $E --docker "$D"
for f in /tmp/r1-evidence/*.log; do echo "== $f"; tail -3 "$f"; done
