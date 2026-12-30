#!/usr/bin/env bash
# Runs as root inside a test container: PackageRepo with many kinds of keys, from every state to every other, changed by
# hand, undone, and with passwords. Only uses repositories made here.
set -euo pipefail
umask 022
R=caravel.core.PackageRepo P=caravel.core.Package www=/srv/www
export GNUPGHOME=/root/pr-gpg no_proxy=localhost NO_PROXY=localhost
. "${BASH_SOURCE%/*}/../lib.sh"
rm -rf $www /root/repos $GNUPGHOME && mkdir -p $www/k /root/repos && mkdir -p -m 700 $GNUPGHOME && cd /
if command -v apt-get >/dev/null; then
  F=apt D=/etc/apt/sources.list.d
  { apt-get install -y -q gnupg openssl python3 || { apt-get update -q && apt-get install -y -q gnupg openssl python3; }; } </dev/null >/dev/null 2>&1
  mv /etc/apt/sources.list $D/* /root/repos/ 2>/dev/null || true
  file=$D/t.sources key=/etc/apt/keyrings/t.gpg
  at() { echo "url='$1', suites={'./'}"; }
else
  F=dnf D=/etc/yum.repos.d
  dnf install -y -q gnupg2 rpm-sign openssl python3 </dev/null >/dev/null 2>&1
  mv $D/* /root/repos/ 2>/dev/null || true
  file=$D/t.repo key=/etc/pki/rpm-gpg/RPM-GPG-KEY-caravel-t
  at() { echo "url='$1'"; }
fi

g() { gpg --batch --quiet --yes --pinentry-mode loopback --passphrase '' "$@" 2>/dev/null; }
print() { gpg --with-colons --fingerprint "$1" 2>/dev/null | awk -F: '/^fpr/ {print $10; exit}'; }
g --quick-gen-key rsa@t rsa3072 sign never
g --quick-gen-key ed@t ed25519 sign never
g --quick-gen-key sub@t rsa3072 cert never
g --quick-add-key "$(print sub@t)" rsa3072 sign never
for k in rsa ed sub; do g --armor --export $k@t >$www/k/$k.asc; g --export $k@t >$www/k/$k.gpg; done
cat $www/k/ed.asc $www/k/rsa.asc >$www/k/two.asc
sed 's/$/\r/' $www/k/rsa.asc >$www/k/crlf.asc
{ printf '\xef\xbb\xbf'; cat $www/k/rsa.asc; } >$www/k/bom.asc
grep -v '^=' $www/k/rsa.asc >$www/k/nosum.asc
sed '1a Comment: Jos\xe9' $www/k/rsa.asc >$www/k/latin1.asc
g --export-secret-keys rsa@t >$www/k/private.gpg

# A repository for each key, and one without, each with a package of its own.
for k in rsa ed sub plain; do
  r=$www/$k d=$(mktemp -d); mkdir $r; chmod 755 "$d"
  if [ $F = apt ]; then
    mkdir "$d/DEBIAN"
    printf 'Package: pk-%s\nVersion: 1\nArchitecture: all\nMaintainer: t <t@t>\nDescription: t\n' $k >"$d/DEBIAN/control"
    dpkg-deb --root-owner-group --build "$d" $r/pk-$k.deb >/dev/null
    (cd $r && dpkg-scanpackages . >Packages 2>/dev/null)
    [ $k = plain ] || {
      { echo "Date: $(date -Ru)"; echo "SHA256:"; echo " $(sha256sum <$r/Packages | cut -d' ' -f1) $(stat -c %s $r/Packages) Packages"; } >$r/Release
      g -u $k@t --clearsign -o $r/InRelease $r/Release
    }
  else
    printf 'Name: pk-%s\nVersion: 1\nRelease: 1\nSummary: t\nLicense: MIT\nBuildArch: noarch\n%%description\nt\n%%files\n' $k >"$d/p.spec"
    rpmbuild --quiet -bb --define "_rpmdir $r" "$d/p.spec" >/dev/null 2>&1
    [ $k = plain ] || rpmsign --define "_gpg_name $k@t" --addsign $r/noarch/*.rpm >/dev/null 2>&1 || [ $k = ed ]
    createrepo_c -q $r
  fi
done
installed() { if [ $F = apt ]; then dpkg-query -W -f='${db:Status-Status}' "$1" 2>/dev/null | grep -qx installed; else rpm -q "$1" >/dev/null; fi; }
trash() { rm -f $D/* $key; if [ $F = apt ]; then dpkg --purge pk-rsa pk-ed pk-sub pk-plain; else rpm -e $(rpm -qa 'pk-*'); fi >/dev/null 2>&1 || true; }

# Everything is served at https://localhost:8443. /auth/ wants ann:s3cret, /html/ is always a page, /slow/ takes 2 seconds.
openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj /CN=localhost -addext subjectAltName=DNS:localhost \
  -keyout /root/tls.key -out /root/tls.crt 2>/dev/null
if [ $F = apt ]; then cp /root/tls.crt /usr/local/share/ca-certificates/t.crt && update-ca-certificates >/dev/null 2>&1
else cp /root/tls.crt /etc/pki/ca-trust/source/anchors/t.crt && update-ca-trust; fi
cat >/root/serve.py <<'EOF'
import base64, http.server, os, socketserver, ssl, time
class Server(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True
class Handler(http.server.SimpleHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def do_GET(self):
        _, mode, rest = (self.path + "/").split("/", 2)
        if mode in ("auth", "html", "slow"):
            self.path = "/" + rest.rstrip("/")
        wanted = "Basic " + base64.b64encode(b"ann:s3cret").decode()
        if mode == "auth" and self.headers.get("Authorization") != wanted or mode == "html":
            self.send_response(200 if mode == "html" else 401)
            self.send_header("WWW-Authenticate", 'Basic realm="x"')
            self.send_header("Content-Length", "13"); self.end_headers(); self.wfile.write(b"<html></html>")
            return
        if mode == "slow":
            time.sleep(2)
        super().do_GET()
os.chdir("/srv/www")
server = Server(("localhost", 8443), Handler)
tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
tls.load_cert_chain("/root/tls.crt", "/root/tls.key")
server.socket = tls.wrap_socket(server.socket, server_side=True)
server.serve_forever()
EOF
python3 /root/serve.py >/dev/null 2>&1 & server=$!
trap 'kill $server' EXIT
for _ in $(seq 50); do (exec 3<>/dev/tcp/localhost/8443) 2>/dev/null && break; sleep 0.1; done
W=https://localhost:8443
trash

for k in rsa.asc rsa.gpg ed.asc ed.gpg sub.asc sub.gpg two.asc crlf.asc bom.asc nosum.asc; do
  r=${k%.*}; [ -d $www/$r ] || r=rsa
  # The rpm of RHEL 8 cannot sign with ed25519.
  if [ $r = ed ] && [ $F = dnf ] && rpm --version | grep -q ' 4\.14'; then continue; fi
  run "2 changed" "$R{name='t', $(at file://$www/$r), key='$www/k/$k'} $P{name='pk-$r'}"
  installed pk-$r || fail "pk-$r is not installed, with the key $k"
  run "2 unchanged, 0 changed" "$R{name='t', $(at file://$www/$r), key='$www/k/$k'} $P{name='pk-$r'}"
  trash
done
run "holds a private key" "$R{name='t', $(at file://$www/rsa), key='$www/k/private.gpg'}"
run "not in key_fingerprint" "$R{name='t', $(at file://$www/rsa), key='$www/k/two.asc', key_fingerprint='$(print rsa@t)'}"
run "1 changed" "$R{name='t', $(at file://$www/rsa), key='$www/k/two.asc', key_fingerprint={'$(print rsa@t)', '$(print ed@t)'}}"
trash
echo "  kinds of keys ok"

# From each state to each other.
state() { for f in $file $key; do if [ -e $f ]; then stat -c '%n %U %a' $f; cat $f | sha256sum; fi; done; }
states=(
  "ensure='absent'"
  "$(at file://$www/rsa), key='$www/k/rsa.asc'"
  "$(at file://$www/rsa), key='$www/k/two.asc', mode='0600', sensitive=true"
  "$(at $W/ed), key='$W/k/ed.asc'"
  "$(at $W/ed), key='$W/k/ed.asc', key_fingerprint='$(print ed@t)', owner='nobody'"
  "$(at file://$www/plain), unsigned=true"
)
wanted=()
for s in "${states[@]}"; do trash; run "resource: 1" "$R{name='t', $s}"; wanted+=("$(state)"); done
for a in "${!states[@]}"; do for b in "${!states[@]}"; do
  trash; run "resource: 1" "$R{name='t', ${states[a]}}"
  if [ "$a" = "$b" ]; then n=0; else n=1; fi
  before=$(state); run "$n would change" "$R{name='t', ${states[b]}}" --check
  [ "$(state)" = "$before" ] || fail "check mode changed something, from $a to $b"
  run "$n changed" "$R{name='t', ${states[b]}}"
  [ "$(state)" = "${wanted[b]}" ] || fail "wrong result from $a to $b"
  run "0 changed" "$R{name='t', ${states[b]}}"
done; done
echo "  every state to every other ok"

A="$R{name='t', ${states[1]}}"
trash; run "1 changed" "$A"
for how in "rm $file" "rm $key" "truncate -s0 $file" "truncate -s0 $key" "chmod 666 $file" "chmod 600 $key" "chown nobody $file"; do
  $how; run "1 would change" "$A" --check; run "1 changed" "$A"
  [ "$(state)" = "${wanted[1]}" ] || fail "not repaired after: $how"
done
for bad in file:///srv/none $W/none $W/html/rsa; do
  run "put back as it was" "$R{name='t', $(at $bad), key='$www/k/ed.asc'}"
  [ "$(state)" = "${wanted[1]}" ] || fail "not put back after $bad"
done
run "2 changed" "$R{name='t', $(at $W/slow/rsa), key='$www/k/rsa.asc'} $P{name='pk-rsa'}"
echo "  repairing and undoing ok"

trash
for n in '' . .. .x -x --help a/b 'a b' 'a%b' 'a$b' 'a;b' 'a\nb' '[a]'; do run "name can hold" "$R{name='$n', ${states[5]}}"; done
for u in '' x '/srv/x' 'https://a b' 'https://a\nTrusted: yes'; do run "url must be" "$R{name='t', $(at "$u"), unsigned=true}"; done
[ -z "$(ls $D)" ] || fail "something invalid was written"
for d in "o'q" 'o;s' 'o[b]' 'o$(id)' 'o=e'; do
  cp -r $www/plain "$www/$d"
  run "2 changed" "$R{name='t', $(at "file://$www/${d//\'/\\\'}"), unsigned=true} $P{name='pk-plain'}"
  trash
done
echo "  odd names and addresses ok"

# A password does not show with `sensitive`.
for s in "$(at https://ann:s3cret@localhost:8443/auth/rsa), key='$www/k/rsa.asc'" \
  "$(at file://$www/rsa), key='https://ann:s3cret@localhost:8443/auth/k/rsa.asc'" \
  "$(at https://ann:s3cret@localhost:8443/none), key='$www/k/rsa.asc'" \
  "$(at file://$www/rsa), key='https://ann:s3cret@localhost:8443/html/x'"; do
  trash; run "resource" "$R{name='t', $s, sensitive=true, mode='0600'}" "--diff --verbose --report /root/report.json"
  ! grep -q s3cret /root/report.json - <<<"$out" || fail "a password shows"
done
echo "  passwords ok"

# What were bugs once.
trash
bugs=0
bug() { # NAME FUNCTION
  if (set -e; "$2") >/tmp/bug.log 2>&1; then echo "  $1 ok"; else
    echo "FAIL: $1: $(tail -1 /tmp/bug.log | cut -c1-200)"; bugs=$((bugs + 1))
  fi
  trash
}
# Was a bug: another entry for the same address with other options makes apt refuse everything, and the run succeeds.
conflict() {
  cp $www/k/rsa.asc /etc/apt/keyrings/hand.asc
  echo "deb [signed-by=/etc/apt/keyrings/hand.asc] file://$www/rsa ./" >$D/hand.list
  run "failed: PackageRepo" "$A"
  apt-get indextargets >/dev/null || fail "apt does not work any more"
}
[ $F = dnf ] || bug "an address that is there already" conflict
# Was a bug: a file read earlier with the same ID wins, here without a check of signatures.
same_id() {
  printf '[t]\nname=t\nbaseurl=file://%s/plain\ngpgcheck=0\n' $www >$D/a.repo
  run "resource" "$A"
  dnf repolist -v 2>/dev/null | grep -q "$www/rsa" || grep -q '^failed' <<<"$out" || fail "the declared repository is not used, and nothing says so"
}
[ $F = apt ] || bug "an ID that is there already" same_id
# Was a bug: after kill -9 while refreshing, a repository that does not work stays, as "unchanged".
killed() {
  python3 -c "
import socket, time
s = socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); s.bind(('localhost', 8081)); s.listen(5); time.sleep(20)" & hang=$!
  sleep 0.5; echo "$R{name='t', $(at http://localhost:8081/x), key='$www/k/rsa.asc'}" >/root/k.cvl
  caravel apply /root/k.cvl & p=$!; sleep 1.5
  kids=$(pgrep -P $p); kill -9 $p $kids $hang; wait $p || true
  run "failed" "$(cat /root/k.cvl)"
}
bug "killed while refreshing" killed
# Was a bug: with skip_if_unavailable in dnf.conf, a repository that does not work counts as one that does.
skipped() {
  cp /etc/dnf/dnf.conf /root/dnf.conf; sed -i '/^skip_if/d' /etc/dnf/dnf.conf; echo skip_if_unavailable=True >>/etc/dnf/dnf.conf
  echo "$R{name='t', $(at file:///srv/none), key='$www/k/rsa.asc'}" >/tmp/t.cvl
  out=$(caravel apply /tmp/t.cvl 2>&1) || true
  cp /root/dnf.conf /etc/dnf/dnf.conf
  grep -q "put back" <<<"$out" || fail "a repository that does not exist was accepted"
}
[ $F = apt ] || bug "skip_if_unavailable" skipped
# Was a bug: a key from an address is not compared with anything afterward, also not with key_fingerprint.
other_key() {
  local s="$R{name='t', $(at file://$www/rsa), key='$W/k/rsa.asc', key_fingerprint='$(print rsa@t)'}"
  run "1 changed" "$s"; cp $www/k/ed.gpg $key; run "1 changed" "$s"
}
bug "a downloaded key that was replaced" other_key
# Was a bug: `unsigned` removes a key file that Caravel did not write.
foreign_key() {
  local k=/etc/pki/rpm-gpg/RPM-GPG-KEY-vendor
  cp $www/k/rsa.asc $k; run "changed" "$R{name='vendor', $(at file://$www/plain), unsigned=true}"; [ -e $k ] || fail "the key file of another package is gone"
}
[ $F = apt ] || bug "a key file of somebody else" foreign_key
# Was a bug: every user can see the password of a key's address in `ps`, also with `sensitive`.
in_ps() {
  echo "$R{name='t', $(at file://$www/rsa), key='https://ann:s3cret@localhost:8443/slow/k/rsa.asc', sensitive=true}" >/tmp/t.cvl
  caravel apply /tmp/t.cvl & sleep 1
  for f in /proc/[0-9]*/cmdline; do tr '\0' ' ' <$f 2>/dev/null; echo; done >/root/ps; wait $! || fail "it failed"
  grep -q "slow\|curl\|apt-helper" /root/ps || fail "it was not downloading"
  ! grep -q "ann:s3cre[t]" /root/ps || fail "a password is in the list of processes"
}
bug "a password in ps" in_ps
# Was a bug: without `sensitive`, the password of a key's address is in the report, unlike the one in `url`.
in_report() {
  run "1 changed" "$R{name='t', $(at file://$www/rsa), key='https://ann:s3cret@localhost:8443/auth/k/rsa.asc'}" "--report /root/report.json"
  ! grep -q s3cret /root/report.json || fail "a password is in the report"
}
bug "a password in the report" in_report
# Was a bug: a page instead of a repository makes apt print the address, with the password.
in_error() {
  run "put back" "$R{name='t', $(at https://ann:s3cret@localhost:8443/html/x), key='$www/k/rsa.asc'}"
  ! grep -q s3cret <<<"$out" || fail "a password is on the screen"
}
bug "a password in an error of apt" in_error
# Was a bug: apt only warns about a component that is not there, and nobody sees that.
component() {
  local d=$www/tree/dists/s; mkdir -p $d/main/binary-all; cp $www/rsa/Packages $d/main/binary-all/
  { echo "Suite: s"; echo "Codename: s"; echo "Architectures: all"; echo "Components: main"; echo "Date: $(date -Ru)"; echo "SHA256:"
    echo " $(sha256sum <$d/main/binary-all/Packages | cut -d' ' -f1) $(stat -c %s $d/main/binary-all/Packages) main/binary-all/Packages"; } >$d/Release
  g -u rsa@t --clearsign -o $d/InRelease $d/Release
  run "typo" "$R{name='t', url='file://$www/tree', suites={'s'}, components={'main', 'typo'}, key='$www/k/rsa.asc'}"
}
[ $F = dnf ] || bug "a component that does not exist" component
# Was a bug: does not wait for another apt that refreshes, and says that the repository does not work.
locked() {
  python3 -c "
import fcntl, time
f = open('/var/lib/apt/lists/lock', 'w'); fcntl.lockf(f, fcntl.LOCK_EX); time.sleep(3)" & lock=$!
  sleep 0.5; echo "$A" >/tmp/t.cvl; out=$(caravel apply /tmp/t.cvl 2>&1) || true; wait $lock
  grep -q "1 changed" <<<"$out" || fail "did not wait: $(head -1 <<<"$out")"
}
[ $F = dnf ] || bug "another apt is refreshing" locked
# Was a bug: undoing gives the files to `owner`, or root, and not to who had them.
owner() {
  run "1 changed" "$A"; chown nobody $file; run "put back" "$R{name='t', $(at file:///srv/none), key='$www/k/rsa.asc'}"
  [ "$(stat -c %U $file)" = nobody ] || fail "undoing changed the owner to $(stat -c %U $file)"
}
bug "the owner after undoing" owner
# Was a bug: rpm keeps its own copy of a key, so one that was made valid for longer never got there.
renewed() {
  local r=$www/renew id
  g --quick-gen-key new@t rsa3072 sign seconds=12; id=$(print new@t)
  mkdir -p $r
  pack() {
    printf 'Name: renew\nVersion: %s\nRelease: 1\nSummary: t\nLicense: MIT\nBuildArch: noarch\n%%%%description\nt\n%%%%files\n' "$1" >/root/renew.spec
    rpmbuild --quiet -bb --define "_rpmdir $r" /root/renew.spec
    rpmsign --define "_gpg_name new@t" --addsign $r/noarch/renew-"$1"-1.noarch.rpm; createrepo_c -q $r
  }
  g --armor --export new@t >$www/k/new.asc; pack 1
  local both="$R{name='t', $(at file://$r), key='$www/k/new.asc'}"
  run "2 changed" "$both $P{name='renew'}"
  sleep 12
  g --quick-set-expire "$id" 1y; g --armor --export new@t >$www/k/new.asc; pack 2
  run "2 changed" "$both $P{name='renew', ensure='latest'}"
  rpm -q renew-2 || fail "the new version is not installed"
}
[ $F = apt ] || bug "a key that was renewed" renewed
# Was a bug: a key with a name in Latin-1 in a comment is refused.
latin1() { run "1 changed" "$R{name='t', $(at file://$www/rsa), key='$www/k/latin1.asc'}"; }
bug "a key with a comment in Latin-1" latin1
# Was a bug: the message for an empty list is about Rust.
empty_list() { run "key_fingerprint must" "$R{name='t', $(at file://$www/rsa), key='$www/k/rsa.asc', key_fingerprint={}}"; }
bug "an empty key_fingerprint" empty_list
# architectures for apt, and lists of mirrors for dnf.
trash
if [ $F = apt ]; then
  arch=$(dpkg --print-architecture) || true
  run "1 changed" "$R{name='t', $(at file://$www/rsa), key='$www/k/rsa.asc', architectures={'$arch'}}"
  grep -qx "Architectures: $arch" $file || fail "no architecture in the file"
  run "1 changed" "$P{name='pk-rsa'}"
  run "architectures must not be empty" "$R{name='t', $(at file://$www/rsa), key='$www/k/rsa.asc', architectures={}}"
  for kind in mirrorlist metalink; do run "only for dnf" "$R{name='t', $kind='https://localhost:8443/x', suites={'./'}, unsigned=true}"; done
else
  echo "file://$www/rsa" >$www/mirrors
  size=$(stat -c %s $www/rsa/repodata/repomd.xml) sum=$(sha256sum <$www/rsa/repodata/repomd.xml | cut -d' ' -f1)
  cat >$www/metalink <<EOF
<?xml version="1.0" encoding="utf-8"?>
<metalink version="3.0" xmlns="http://www.metalinker.org/" type="dynamic" xmlns:mm0="http://fedorahosted.org/mirrormanager">
<files><file name="repomd.xml"><mm0:timestamp>1</mm0:timestamp><size>$size</size><verification><hash type="sha256">$sum</hash></verification>
<resources maxconnections="1"><url protocol="file" type="file" preference="100">file://$www/rsa/repodata/repomd.xml</url></resources></file></files></metalink>
EOF
  run "1 changed" "$R{name='t', mirrorlist='file://$www/mirrors', key='$www/k/rsa.asc'}"
  grep -qx "mirrorlist=file://$www/mirrors" $file || fail "no mirrorlist in the file"
  run "1 changed" "$P{name='pk-rsa'}"; trash
  run "1 changed" "$R{name='t', metalink='file://$www/metalink', key='$www/k/rsa.asc'}"
  run "1 changed" "$P{name='pk-rsa'}"
  run "put back" "$R{name='t', mirrorlist='file://$www/no-such-list', key='$www/k/rsa.asc'}"
  grep -q metalink $file || fail "did not put the old address back"
  run "only for apt" "$R{name='t', url='file://$www/rsa', key='$www/k/rsa.asc', architectures={'amd64'}}"
fi
run "set only one of url, mirrorlist and metalink" "$R{name='t', url='file://$www/rsa', mirrorlist='file://$www/m', unsigned=true}"
trash
# A file of the system is only taken over, and never deleted as it is.
echo "# from a package" >$file
for check in "" --check; do run "is not from Caravel" "$R{name='t', ensure='absent'}" $check; done
[ "$(cat $file)" = "# from a package" ] || fail "changed the file of a package"
run "1 changed" "$R{name='t', $(at file://$www/rsa), key='$www/k/rsa.asc'}"
run "1 changed" "$R{name='t', ensure='absent'}"; [ ! -e $file ] || fail "did not delete its own"
trash
mv /root/repos/* $D/ 2>/dev/null || true
[ $bugs = 0 ] || fail "$bugs failures"
