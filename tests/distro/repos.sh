#!/usr/bin/env bash
# Runs as root inside a test container: PackageRepo with a signed repository made here.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/lib.sh"
R=caravel.core.PackageRepo P=caravel.core.Package
work=/srv/repo
rm -rf $work /tmp/www && mkdir -p $work /tmp/www
export GNUPGHOME=/root/repo-gpg no_proxy=localhost NO_PROXY=localhost
mkdir -p -m 700 $GNUPGHOME

if command -v apt-get >/dev/null; then
  apt-get install -y -q gnupg openssl python3 >/dev/null 2>&1
  file=/etc/apt/sources.list.d/test.sources key=/etc/apt/keyrings/test.gpg
  where="url='file://$work', suites={'./'}" broken="url='file:///srv/none', suites={'./'}"
else
  dnf install -y -q gnupg2 rpm-sign openssl python3 >/dev/null 2>&1
  file=/etc/yum.repos.d/test.repo key=/etc/pki/rpm-gpg/RPM-GPG-KEY-caravel-test
  where="url='file://$work'" broken="url='file:///srv/none'"
fi
for k in good other; do
  gpg --batch --quiet --passphrase '' --quick-gen-key "$k@test" rsa3072 sign never 2>/dev/null
  gpg --armor --export "$k@test" >/tmp/www/$k.asc
done
cp /tmp/www/*.asc /tmp/

# A package called signed-demo, in a repository signed with the good key.
d=$(mktemp -d); chmod 755 "$d"
if command -v apt-get >/dev/null; then
  mkdir "$d/DEBIAN"
  printf 'Package: signed-demo\nVersion: 1\nArchitecture: all\nMaintainer: t <t@t>\nDescription: t\n' >"$d/DEBIAN/control"
  dpkg-deb --root-owner-group --build "$d" $work/signed-demo.deb >/dev/null
  (cd $work && dpkg-scanpackages . >Packages 2>/dev/null)
  {
    echo "Date: $(date -Ru)"
    echo "SHA256:"
    echo " $(sha256sum $work/Packages | cut -d' ' -f1) $(stat -c %s $work/Packages) Packages"
  } >$work/Release
  gpg --batch --quiet -u good@test --clearsign -o $work/InRelease $work/Release
else
  printf 'Name: signed-demo\nVersion: 1\nRelease: 1\nSummary: t\nLicense: MIT\nBuildArch: noarch\n%%description\nt\n%%files\n' >"$d/p.spec"
  rpmbuild --quiet -bb --define "_rpmdir $work" "$d/p.spec" >/dev/null
  rpmsign --define '_gpg_name good@test' --addsign $work/noarch/*.rpm >/dev/null 2>&1
  createrepo_c -q $work
fi

# With a key that an earlier step makes, --check says the same as the real run.
L="caravel.core.Exec{command='cp /tmp/good.asc /tmp/later.asc'} $R{name='test', $where, key='/tmp/later.asc'}"
run "2 would change" "$L" --check
said=$(grep -o "PackageRepo .*" <<<"$out")
run "2 changed" "$L"
found "$said" || fail "check said '$said', and the real run: $out"
run "1 changed" "$R{name='test', ensure='absent'}"
rm /tmp/later.asc

C="$R{name='test', $where, key='/tmp/good.asc'}"
run "2 would change" "$C $P{name='signed-demo'}" --check
[ ! -e $file ] || fail "check mode wrote a file"
# The package is found without a refresh of its own.
run "2 changed" "$C $P{name='signed-demo'}"
run "2 unchanged, 0 changed" "$C $P{name='signed-demo'}"
[ "$(stat -c '%U %a' $file $key | tr '\n' ' ')" = "root 644 root 644 " ] || fail "wrong owner or mode"
run "1 changed" "$P{name='signed-demo', ensure='absent'}"
echo "  a signed repository ok"

# One that does not work is put back as it was, so that others still do.
cp $file /tmp/before
run "put back as it was" "$R{name='test', $broken, key='/tmp/good.asc'}"
cmp -s $file /tmp/before || fail "did not restore the repository"
run "put back as it was" "$R{name='new', $broken, key='/tmp/good.asc'}"
[ -z "$(ls /etc/apt/sources.list.d/new* /etc/apt/keyrings/new* /etc/yum.repos.d/new* /etc/pki/rpm-gpg/*-new 2>/dev/null)" ] ||
  fail "left a broken repository"
run "is not a PGP public key" "$R{name='test', $where, key='/etc/passwd'}"
# One that is private stays so, also when a change to it is undone. apt still has to read the key.
run "1 changed" "$R{name='test', $where, key='/tmp/good.asc', sensitive=true, mode='0600'}"
[ "$(stat -c %a $file $key | tr '\n' ' ')" = "600 644 " ] || fail "the modes of a private repository are wrong"
run "details hidden" "$R{name='test', $broken, key='/tmp/good.asc', sensitive=true}"
run "put back as it was" "$R{name='test', $broken, key='/tmp/good.asc'}"
[ "$(stat -c %a $file)" = 600 ] || fail "undoing a change made a private file readable"
echo "  broken repositories ok"

run "1 changed" "$R{name='test', ensure='absent'}"
[ ! -e $file ] && [ ! -e $key ] || fail "left files behind"
run "0 changed" "$R{name='test', ensure='absent'}"

# The wrong key. apt notices at once, and dnf when it installs.
if command -v apt-get >/dev/null; then
  run "put back as it was" "$R{name='test', $where, key='/tmp/other.asc'}"
else
  # rpm trusts the keys it has seen for any repository, so it must forget this one.
  forget() { rpm -e "$(rpm -q gpg-pubkey --qf '%{name}-%{version}-%{release} %{summary}\n' | awk '/good@test/ {print $1}')"; }
  forget
  run "1 failed" "$R{name='test', $where, key='/tmp/other.asc'} $P{name='signed-demo'}"
  rpm -q signed-demo >/dev/null && fail "installed a package signed by another key"
  run "1 changed" "$R{name='test', ensure='absent'}"
fi
# A repository that never had a signature: apt refuses one that lost it.
cp -r $work /srv/plain && rm -f /srv/plain/*Release
run "put back as it was" "$R{name='test', $broken, unsigned=true}"
run "2 changed" "$R{name='test', ${where//$work//srv/plain}, unsigned=true} $P{name='signed-demo'}"
[ ! -e $key ] || fail "a key without use"
run "2 changed" "$P{name='signed-demo', ensure='absent'} $R{name='test', ensure='absent'}"
echo "  wrong and missing keys ok"

# A key from an https address, downloaded once.
cd /tmp/www
echo "<html>Moved</html>" >page.html
openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj /CN=localhost -addext subjectAltName=DNS:localhost \
  -keyout /tmp/tls.key -out /tmp/tls.crt 2>/dev/null
cat >/tmp/serve.py <<'EOF'
import http.server, socketserver, ssl
class Server(socketserver.ThreadingMixIn, http.server.HTTPServer):  # Python 3.6 has no other
    daemon_threads = True
handler = http.server.SimpleHTTPRequestHandler
handler.protocol_version = "HTTP/1.1"  # apt rejects a connection closed without a TLS goodbye
server = Server(("localhost", 8443), handler)
tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
tls.load_cert_chain("/tmp/tls.crt", "/tmp/tls.key")
server.socket = tls.wrap_socket(server.socket, server_side=True)
server.serve_forever()
EOF
serve() {
  python3 /tmp/serve.py >/dev/null 2>&1 & server=$!
  for _ in $(seq 50); do (exec 3<>/dev/tcp/localhost/8443) 2>/dev/null && return; sleep 0.1; done
  fail "the test web server did not start"
}
serve
U="$R{name='test', $where, key='https://localhost:8443/good.asc'}"
run "downloading the key" "$U" # not a trusted certificate
[ ! -e $file ] || fail "used a key from an untrusted server"
if command -v apt-get >/dev/null; then
  cp /tmp/tls.crt /usr/local/share/ca-certificates/test.crt && update-ca-certificates >/dev/null 2>&1
else
  cp /tmp/tls.crt /etc/pki/ca-trust/source/anchors/test.crt && update-ca-trust
fi
run "1 would change" "$U" --check
run "2 changed" "$U $P{name='signed-demo'}"
run "is not a PGP public key" "$R{name='test', $where, key='https://localhost:8443/page.html'}"
kill $server
run "0 changed" "$U"
serve
print=$(gpg --with-colons --fingerprint good@test | awk -F: '/^fpr/ {print $10; exit}')
cat good.asc other.asc >both.asc
run "not in key_fingerprint" "$R{name='test', $where, key='https://localhost:8443/other.asc', key_fingerprint='$print'}"
run "not in key_fingerprint" "$R{name='test', $where, key='https://localhost:8443/both.asc', key_fingerprint='$print'}"
run "0 changed" "$U"
run "1 changed" "$R{name='test', $where, key='https://localhost:8443/good.asc', key_fingerprint='$print'}"
kill $server
run "2 changed" "$P{name='signed-demo', ensure='absent'} $R{name='test', ensure='absent'}"
# Several keys in one binary file, where the second is the one that signs.
gpg --export other@test good@test >/tmp/both.gpg
! command -v rpm >/dev/null || forget
run "2 changed" "$R{name='test', $where, key='/tmp/both.gpg'} $P{name='signed-demo'}"
run "2 changed" "$P{name='signed-demo', ensure='absent'} $R{name='test', ensure='absent'}"
echo "  keys from an address ok"
