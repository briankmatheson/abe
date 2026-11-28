#!/bin/bash
# Manual check of claims and the fence handover against a real nvmet, on
# one box with two local IPv4 addresses standing in for two boxes. Needs
# root (nvme-cli, nft, ss, jq), a running abe and a second local address
# (ALT) that abe's API and nvmet both answer on. CI cannot run it (no
# nvmet in the builder); run it on a box with nvmet before a release:
#   sudo tests/fence-handover.sh                 # reads /etc/default/abe
#   sudo ALT=10.22.1.2 ABE_URL=https://10.22.1.1:2 tests/fence-handover.sh
#
# What it proves, with "A" = this box's default source address and "B" =
# ALT:
#   1. a claim by the holder that created the volume does not disturb it;
#   2. a claim by B while A is connected and writing returns only after
#      A's connections to the port are gone, and no write of A's lands
#      after it returns (B reads the same block twice, seconds apart);
#   3. A's stale claim is a 409 that names B and the new epoch;
#   4. A cannot connect any more; B can;
#   5. a claim with a hostnqn admits only that host NQN;
#   6. GET /id from A (the implicit, pre-claim path) cuts B the same way
#      and bumps the epoch.
set -euo pipefail
cfg() { [ -r /etc/default/abe ] && sed -n "s/^$1=\(.*\)/\1/p" /etc/default/abe | tail -1 | tr -d '"'"'"; true; }
ABE_TLS=${ABE_TLS:-$(cfg ABE_TLS)}; ABE_TLS=${ABE_TLS:-on}
ABE_TLS_CERT=${ABE_TLS_CERT:-$(cfg ABE_TLS_CERT)}; ABE_TLS_CERT=${ABE_TLS_CERT:-/etc/abe/cert.pem}
ABE_TLS_KEY=${ABE_TLS_KEY:-$(cfg ABE_TLS_KEY)}; ABE_TLS_KEY=${ABE_TLS_KEY:-/etc/abe/key.pem}
ABE_TLS_CA=${ABE_TLS_CA:-$(cfg ABE_TLS_CA)}; ABE_TLS_CA=${ABE_TLS_CA:-/etc/abe/ca.pem}
if [ "$ABE_TLS" = off ]; then
    SCHEME=http; CURL="curl"
else
    SCHEME=https; CURL="curl --cacert $ABE_TLS_CA --cert $ABE_TLS_CERT --key $ABE_TLS_KEY"
fi
if [ -z "${ABE_URL:-}" ]; then
    listen=$(cfg ABE_LISTEN); listen=${listen:-10.222.222.0:2}; listen=${listen%%,*}; listen=${listen// /}
    ABE_URL="$SCHEME://${listen/0.0.0.0/127.0.0.1}"
fi
URL=$ABE_URL
APIHOST=$(echo "$URL" | sed -E 's#^[a-z]+://##; s#/.*##; s#:[0-9]+$##')
MYIP=$(ip -o route get "$APIHOST" 2>/dev/null | sed -n 's/.* src \([0-9.]*\).*/\1/p' | head -1)
modprobe nvme-tcp 2>/dev/null || true
pass() { echo "  ok  $*"; }
fail() { echo "FAIL $*" >&2; exit 1; }

TRADDR=$($CURL -sf "$URL/volumes" | jq -r '.[0].traddr // empty')
[ -n "$TRADDR" ] || TRADDR=$APIHOST
ALT=${ALT:-$(ip -4 -o addr show scope global | awk '{print $4}' | cut -d/ -f1 | grep -vxF -e "$MYIP" -e "$TRADDR" -e "$APIHOST" | head -1 || true)}
[ -n "$ALT" ] || fail "needs a second local IPv4 address (set ALT)"
$CURL -sf "$URL/version" | jq -e '.features | index("claim")' >/dev/null || fail "this abe has no claim feature"

tmp=$(mktemp -d)
id=""
writer=""
cleanup() {
    set +e
    [ -n "$writer" ] && kill "$writer" 2>/dev/null
    if [ -n "$id" ]; then
        nvme disconnect -n "$id" >/dev/null 2>&1
        $CURL -s -o /dev/null -X DELETE "$URL/id/$id"
    fi
    rm -rf "$tmp"
}
trap cleanup EXIT

dashed() { echo "$1" | sed -E 's/(.{8})(.{4})(.{4})(.{4})(.{12})/\1-\2-\3-\4-\5/'; }
byid() { echo "/dev/disk/by-id/nvme-uuid.$(dashed "$1")"; }
connect() {
    local dev; dev=$(byid "$1"); shift
    nvme connect -t tcp -a "$TRADDR" -s "$port" -n "$id" "$@" >/dev/null || return 1
    for _ in $(seq 1 100); do [ -e "$dev" ] && break; sleep 0.1; done
    [ -e "$dev" ] && udevadm settle 2>/dev/null; [ -e "$dev" ]
}
refused() { ! nvme connect -t tcp -a "$TRADDR" -s "$port" -n "$id" --ctrl-loss-tmo 2 "$@" >/dev/null 2>&1 || { nvme disconnect -n "$id" >/dev/null 2>&1; false; }; }
# claim FROM HOLDER EPOCH [HOSTNQN] -> body; the HTTP code in $tmp/code
claim() {
    local body
    body=$(jq -nc --arg h "$2" --argjson e "$3" --arg n "${4:-}" \
        '{holder: $h, vm: "fence-handover-test", expect_epoch: $e} + (if $n == "" then {} else {hostnqn: $n} end)')
    $CURL -s --interface "$1" -o "$tmp/body" -w '%{http_code}' -X POST \
        -H 'content-type: application/json' -d "$body" "$URL/claim/$id" > "$tmp/code"
    cat "$tmp/body"
}
code() { cat "$tmp/code"; }
# connections from IP to the port that the kernel still has
conns() { ss -Htn state established "( sport = :$port )" | awk '{print $4}' | grep -c "^$1:" || true; }
block0() { dd if="$1" bs=4096 count=1 iflag=direct status=none | tr -d '\0' | head -1; }

# ---- 1. create from A, connect from A, claim it as A: no blip -------------
r=$($CURL -sf "$URL/configure?bytes=$((64<<20))&raw=true") || fail "configure"
id=$(echo "$r" | jq -r .id); port=$(echo "$r" | jq -r .port)
[ "$($CURL -sf "$URL/claim/$id" | jq -r .epoch)" = 0 ] || fail "a new volume is not at epoch 0"
connect "$id" --host-traddr "$MYIP" --ctrl-loss-tmo 2 || fail "connect from $MYIP"
dev=$(byid "$id")
c=$(claim "$MYIP" box-a 0)
[ "$(code)" = 200 ] && [ "$(echo "$c" | jq -r .epoch)" = 1 ] || fail "claim by box-a: $(code) $c"
[ "$(conns "$MYIP")" -ge 1 ] || fail "claiming its own volume cut box-a"
pass "box-a claimed its own volume (epoch 1) without losing its connection"

# ---- 2. B claims while A is writing --------------------------------------
( i=0; while :; do i=$((i+1)); printf 'seq %08d\n' "$i" | dd of="$dev" bs=4096 count=1 conv=sync oflag=direct status=none 2>/dev/null || exit 0; echo "$i" > "$tmp/last"; done ) &
writer=$!
sleep 2
[ -s "$tmp/last" ] || fail "the writer on $MYIP never wrote"
c=$(claim "$ALT" box-b 1)
[ "$(code)" = 200 ] && [ "$(echo "$c" | jq -r .epoch)" = 2 ] && [ "$(echo "$c" | jq -r .client)" = "$ALT" ] || fail "claim by box-b: $(code) $c"
n=$(conns "$MYIP"); [ "$n" = 0 ] || fail "$n connection(s) from $MYIP to $port still established after the claim returned"
pass "box-b's claim returned with no connection from $MYIP left (last write acknowledged to A: $(cat "$tmp/last"))"

# ---- 3. A's stale claim ---------------------------------------------------
c=$(claim "$MYIP" box-a 1)
[ "$(code)" = 409 ] && [ "$(echo "$c" | jq -r .holder)" = box-b ] && [ "$(echo "$c" | jq -r .epoch)" = 2 ] || fail "stale claim: $(code) $c"
pass "box-a's stale claim: 409, holder box-b, epoch 2"

# ---- 4. A is out, B is in, and no late write of A's lands ----------------
wait "$writer" 2>/dev/null || true; writer=""
nvme disconnect -n "$id" >/dev/null 2>&1 || true
refused --host-traddr "$MYIP" || fail "nvme connect from $MYIP works after box-b's claim"
connect "$id" --host-traddr "$ALT" || fail "connect from $ALT"
v1=$(block0 "$dev"); sleep 5; v2=$(block0 "$dev")
[ "$v1" = "$v2" ] || fail "block 0 changed after the claim: $v1 -> $v2 (a write from $MYIP landed late)"
pass "box-b reads '$v1' twice, 5 s apart: nothing of box-a's landed after the claim"

# ---- 5. hostnqn: only that host is admitted ------------------------------
nqn=$(cat /etc/nvme/hostnqn 2>/dev/null || nvme gen-hostnqn)
c=$(claim "$ALT" box-b 2 "$nqn")
[ "$(code)" = 200 ] && [ "$(echo "$c" | jq -r .hostnqn)" = "$nqn" ] || fail "claim with hostnqn: $(code) $c"
nvme disconnect -n "$id" >/dev/null 2>&1 || true
refused --host-traddr "$ALT" --hostnqn "nqn.2014-08.org.nvmexpress:uuid:00000000-0000-0000-0000-000000000000" \
    || fail "another host NQN connected after the claim named $nqn"
connect "$id" --host-traddr "$ALT" --hostnqn "$nqn" || fail "connect with the claimed host NQN"
pass "only $nqn is admitted (epoch 3)"

# ---- 6. the implicit path: GET /id from A cuts B -------------------------
g=$($CURL -sf "$URL/id/$id") || fail "GET /id from $MYIP (is ABE_FENCE_REQUIRE_CLAIM on? then a 409 is right)"
[ "$(echo "$g" | jq -r .client)" = "$MYIP" ] || fail "GET /id fenced to $(echo "$g" | jq -r .client)"
n=$(conns "$ALT"); [ "$n" = 0 ] || fail "$n connection(s) from $ALT survive GET /id from $MYIP"
cl=$($CURL -sf "$URL/claim/$id")
[ "$(echo "$cl" | jq -r .epoch)" = 4 ] && [ "$(echo "$cl" | jq -r .holder)" = null ] || fail "after GET /id: $cl"
pass "GET /id from $MYIP cut $ALT and moved the claim to epoch 4 (no holder)"

echo "all passed"
