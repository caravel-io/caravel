#!/usr/bin/env bash
# Runs as root inside a systemd test container: Archive.
set -euo pipefail
umask 022
fail() { echo "FAIL: $*" >&2; exit 1; }
run() {
  local want=$1 out
  echo "$2" >/tmp/t.cvl
  out=$(caravel apply /tmp/t.cvl ${3:-} 2>&1) || true
  grep -qF -- "$want" <<<"$out" || { echo "$out"; fail "expected '$want' from: $2"; }
}
export no_proxy=localhost NO_PROXY=localhost
A=caravel.core.Archive
if command -v apt-get >/dev/null; then
  apt-get install -y -q openssl python3 >/dev/null 2>&1
else
  dnf install -y -q openssl python3 tar gzip >/dev/null 2>&1
fi
id packer >/dev/null 2>&1 || useradd packer
rm -rf /tmp/a /opt/app && mkdir -p /tmp/a/www && cd /tmp/a

# Two versions, with things that should not be unpacked as they are.
for v in 1 2; do
  mkdir -p app-$v/bin
  echo "version $v" >app-$v/bin/app
  chmod 4777 app-$v/bin/app
  echo "only in $v" >app-$v/only-$v
  chmod 600 app-$v/only-$v
  ln -s bin/app app-$v/link
  chown -R 12345:12345 app-$v
  tar -czf app-$v.tar.gz app-$v
done
tar -cJf app-2.tar.xz app-2
python3 - <<'EOF'
import zipfile
with zipfile.ZipFile("app.zip", "w") as z:
    z.writestr("tool", "from a zip\n")
    z.writestr("doc/README", "read me\n")
EOF
sha() { sha256sum "$1" | cut -d' ' -f1; }
T="$A{path='/opt/app', strip=1, source="

run "1 would change" "$T'/tmp/a/app-1.tar.gz'}" --check
[ ! -e /opt/app ] || fail "check mode unpacked"
(umask 077 && run "1 changed" "$T'/tmp/a/app-1.tar.gz'}")
run "1 unchanged, 0 changed" "$T'/tmp/a/app-1.tar.gz'}"
[ "$(cat /opt/app/link)" = "version 1" ] || fail "not unpacked"
[ "$(stat -c '%U %G %a' /opt/app /opt/app/bin/app /opt/app/only-1 | tr '\n' ' ')" = \
  "root root 755 root root 755 root root 600 " ] || fail "wrong owner or mode"
# A new version leaves nothing of the old one, and what fails changes nothing.
run "is not the archive expected" "$T'/tmp/a/app-2.tar.gz', sha256='$(sha app-1.tar.gz)'}"
run "unpacking failed" "$T'/etc/passwd'}"
run "single folder at the top" "$A{path='/opt/app', source='/tmp/a/app-2.tar.gz', strip=2}"
[ "$(cat /opt/app/bin/app)" = "version 1" ] || fail "a failure changed the folder"
run "1 changed" "$T'/tmp/a/app-2.tar.xz', sha256='$(sha app-2.tar.xz | tr a-f A-F)', owner='packer', group='packer'}"
[ ! -e /opt/app/only-1 ] && [ -e /opt/app/only-2 ] || fail "the old version is still there"
[ "$(stat -c '%U %G' /opt/app /opt/app/bin/app /opt/app/link | sort -u)" = "packer packer" ] || fail "wrong owner"
run "(strip, owner, group)" "$A{path='/opt/app', source='/tmp/a/app-2.tar.xz'}"
[ -e /opt/app/app-2/only-2 ] || fail "strip = 0 left out a folder"
[ -z "$(ls -A /opt /var/tmp | grep -i '^\.\(caravel\|tmp\)')" ] || fail "left temporary files"
echo "  unpacking and replacing ok"

mkdir -p /opt/mine /opt/empty && echo keep >/opt/mine/file
run "not from an Archive" "$A{path='/opt/mine', source='/tmp/a/app-1.tar.gz'}"
run "not from an Archive" "$A{path='/opt/mine', ensure='absent'}"
[ -e /opt/mine/file ] || fail "deleted a folder that is not from an archive"
run "1 changed" "$A{path='/opt/empty', source='/tmp/a/app-1.tar.gz'}"
run "parent directory" "$A{path='/opt/none/app', source='/tmp/a/app-1.tar.gz'}"
# Something mounted in it, also from the same filesystem, is never deleted.
mkdir /opt/app/data && mount --bind /opt/mine /opt/app/data
run "it is a mount point" "$T'/tmp/a/app-1.tar.gz'}"
run "it is a mount point" "$A{path='/opt/app', ensure='absent'}"
run "it is a mount point" "caravel.core.File{path='/opt', ensure='directory', source='/tmp/a/www', purge=true}"
[ -e /opt/mine/file ] || fail "deleted what was mounted in the folder"
umount /opt/app/data
if [ ! -e /usr/bin/unzip ]; then
  run "declare the package \"unzip\"" "$A{path='/opt/zip', source='/tmp/a/app.zip'}"
  run "changed" "caravel.core.Package{name='unzip', refresh=true}"
fi
run "1 changed" "$A{path='/opt/zip', source='/tmp/a/app.zip'}"
[ "$(cat /opt/zip/tool /opt/zip/doc/README | head -1)" = "from a zip" ] || fail "the zip was not unpacked"
echo "  zip files and folders in use ok"

# From an address.
openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj /CN=localhost -addext subjectAltName=DNS:localhost \
  -keyout /tmp/a/tls.key -out /tmp/a/tls.crt 2>/dev/null
cat >serve.py <<'EOF'
import http.server, socketserver, ssl, sys
class Server(socketserver.ThreadingMixIn, http.server.HTTPServer):  # Python 3.6 has no other
    daemon_threads = True
class Handler(http.server.SimpleHTTPRequestHandler):
    protocol_version = "HTTP/1.1"  # apt rejects a connection closed without a TLS goodbye
    def do_GET(self):
        if self.path.startswith("/moved/"):
            self.send_response(302)
            self.send_header("Location", self.path[len("/moved"):])
            self.send_header("Content-Length", "0")
            self.end_headers()
        else:
            super().do_GET()
port, tls = int(sys.argv[1]), len(sys.argv) > 2
server = Server(("localhost", port), Handler)
if tls:
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain("/tmp/a/tls.crt", "/tmp/a/tls.key")
    server.socket = context.wrap_socket(server.socket, server_side=True)
server.serve_forever()
EOF
cp app-*.tar.* www/ && cd www
python3 ../serve.py 8444 tls >/dev/null 2>&1 & secure=$!
python3 ../serve.py 8081 >/dev/null 2>&1 & plain=$!
for port in 8444 8081; do
  for i in $(seq 51); do
    [ "$i" -le 50 ] || fail "the test web server did not start"
    (exec 3<>/dev/tcp/localhost/$port) 2>/dev/null && break
    sleep 0.1
  done
done
U="$T'https://localhost:8444"
run "downloading" "$U/app-1.tar.gz'}" # not a trusted certificate
if command -v apt-get >/dev/null; then
  cp /tmp/a/tls.crt /usr/local/share/ca-certificates/archives.crt && update-ca-certificates >/dev/null 2>&1
else
  cp /tmp/a/tls.crt /etc/pki/ca-trust/source/anchors/archives.crt && update-ca-trust
fi
run "1 would change" "$U/app-1.tar.gz'}" --check
run "1 changed" "$U/moved/app-1.tar.gz'}"
[ "$(cat /opt/app/bin/app)" = "version 1" ] || fail "not downloaded"
run "downloading" "$U/none.tar.gz'}"
run "is not the archive expected" "$U/app-2.tar.gz', sha256='$(sha app-1.tar.gz)'}"
[ "$(cat /opt/app/bin/app)" = "version 1" ] || fail "a failed download changed the folder"
run "1 changed" "$T'http://localhost:8081/app-2.tar.gz', sha256='$(sha app-2.tar.gz)'}"
run "set sha256" "$T'http://localhost:8081/app-2.tar.gz'}"
kill $secure $plain
# It does not need the server again.
run "0 changed" "$T'http://localhost:8081/app-2.tar.gz', sha256='$(sha app-2.tar.gz)'}"
echo "  downloading ok"

for name in app zip empty; do
  run "1 changed" "$A{path='/opt/$name', ensure='absent'}"
  run "0 changed" "$A{path='/opt/$name', ensure='absent'}"
  [ ! -e /opt/$name ] || fail "left /opt/$name behind"
done
cd / && rm -rf /tmp/a /opt/mine
userdel -r packer 2>/dev/null || true
echo "  removing ok"
