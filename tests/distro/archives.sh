#!/usr/bin/env bash
# Runs as root inside a systemd test container: Archive, and File with an address.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/lib.sh"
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
run "is not the file expected" "$T'/tmp/a/app-2.tar.gz', sha256='$(sha app-1.tar.gz)'}"
run "unpacking failed" "$T'/etc/passwd'}"
run "single folder at the top" "$A{path='/opt/app', source='/tmp/a/app-2.tar.gz', strip=2}"
[ "$(cat /opt/app/bin/app)" = "version 1" ] || fail "a failure changed the folder"
run "1 changed" "$T'/tmp/a/app-2.tar.xz', sha256='$(sha app-2.tar.xz | tr a-f A-F)', owner='packer', group='packer'}"
[ ! -e /opt/app/only-1 ] && [ -e /opt/app/only-2 ] || fail "the old version is still there"
[ "$(stat -c '%U %G' /opt/app /opt/app/bin/app /opt/app/link | sort -u)" = "packer packer" ] || fail "wrong owner"
run "(strip " "$A{path='/opt/app', source='/tmp/a/app-2.tar.xz'}"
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
mkdir -p /opt/deep/app/data && mount --bind /opt/mine /opt/deep/app/data
run "it is a mount point" "caravel.core.File{path='/opt/deep', ensure='directory', source='/tmp/a/www', purge=true}"
run "/opt holds the system" "caravel.core.File{path='/opt', ensure='directory', source='/tmp/a/www', purge=true}"
[ -e /opt/mine/file ] || fail "deleted what was mounted in the folder"
umount /opt/app/data /opt/deep/app/data
rm -r /opt/deep
if [ ! -e /usr/bin/unzip ]; then
  run "declare the package \"unzip\"" "$A{path='/opt/zip', source='/tmp/a/app.zip'}"
  run "changed" "caravel.core.Package{name='unzip'}"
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
        with open("/tmp/a/requests", "a") as log:
            log.write(self.path + "\n")
        if self.path.startswith("/short/"):
            self.send_response(200)
            self.send_header("Content-Length", "1000")
            self.end_headers()
            self.wfile.write(b"half of it")
            self.close_connection = True
        elif self.path.startswith("/moved/"):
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
run "is not the file expected" "$U/app-2.tar.gz', sha256='$(sha app-1.tar.gz)'}"
[ "$(cat /opt/app/bin/app)" = "version 1" ] || fail "a failed download changed the folder"
# A download that is larger than max_size.
head -c 3000000 /dev/urandom >big.tar.gz
run "is larger than 1000000 bytes, which is the limit here; if that is right, set max_size" "$U/big.tar.gz', max_size='1MB'}"
[ "$(cat /opt/app/bin/app)" = "version 1" ] || fail "a download that is too large changed the folder"
run "1 changed" "$T'http://localhost:8081/app-2.tar.gz', sha256='$(sha app-2.tar.gz)'}"
run "set sha256" "$T'http://localhost:8081/app-2.tar.gz'}"
# A password in the address is shown nowhere, and a new one is no reason to download again.
run "1 changed" "local a = ${U/localhost/ann:hidden@localhost}/app-1.tar.gz'} print(a.source)"
if caravel apply /tmp/t.cvl --output json 2>&1 | grep hidden || grep hidden /opt/app/.caravel-archive; then fail "showed a password"; fi
run "0 changed" "${U/localhost/ann:other@localhost}/app-1.tar.gz'}"

# A File.
F="caravel.core.File{path='/opt/tool', source='https://localhost:8444"
printf 'version 1\n' >tool-1 && printf 'version 2\n' >tool-2 && : >/tmp/a/requests
holds() { [ "$(cat /opt/tool)" = "$1" ] || fail "/opt/tool does not hold '$1'"; }
asked() { [ "$(wc -l </tmp/a/requests)" = "$1" ] || { cat /tmp/a/requests; fail "expected $1 requests"; }; }
run "1 would change" "$F/tool-1'}" --check
asked 0
[ ! -e /opt/tool ] || fail "check mode wrote the file"
run "1 changed" "$F/moved/tool-1', mode='0755'}"
holds "version 1"
[ "$(stat -c '%U %a' /opt/tool)" = "root 755" ] || fail "wrong owner or mode"
asked 2
run "0 changed" "$F/moved/tool-1', mode='0755'}"
run "(mode 0755 -> 0700)" "$F/moved/tool-1', mode='0700'}"
asked 2
run "not showing the diff" "$F/tool-2'}" --diff
holds "version 2"
chmod 0644 /opt/tool
run "+version 1" "$F/tool-1'}" --diff
run "+version 2" "$F/tool-2'}" --diff
holds "version 2"
echo edited >/opt/tool
run "(content)" "$F/tool-2'}"
holds "version 2"
run "(content)" "caravel.core.File{path='/opt/tool', content='mine'}"
run "(content)" "$F/tool-2'}"
holds "version 2"

# A Package. Without sha256, it is downloaded once, also if the address has a newer one later.
pack() { # VERSION FILE
  local d; d=$(mktemp -d)
  if command -v apt-get >/dev/null; then
    chmod 755 "$d"; mkdir "$d/DEBIAN"
    printf 'Package: fetched\nVersion: %s-1\nArchitecture: all\nMaintainer: t <t@t>\nDescription: t\n' "$1" >"$d/DEBIAN/control"
    dpkg-deb --build "$d" "$2" >/dev/null
  else
    printf 'Name: fetched\nVersion: %s\nRelease: 1\nSummary: t\nLicense: MIT\nBuildArch: noarch\n%%description\nt\n%%files\n' "$1" >"$d/p.spec"
    rpmbuild -bb --define "_rpmdir $d" "$d/p.spec" >/dev/null 2>&1 && cp "$d"/noarch/*.rpm "$2"
  fi
  rm -rf "$d"
}
pack 1.0 latest-package; pack 2.0 other-package
P="caravel.core.Package{name='fetched', source='https://ann:hidden@localhost:8444"
: >/tmp/a/requests
run "Package fetched (installed)" "$P/latest-package'}" --check
asked 0
run "Package fetched (installed)" "$P/latest-package'}"
asked 1
pack 2.0 latest-package
run "0 changed" "$P/latest-package'}"
run "1 unchanged" "$P/latest-package'}" --check
asked 1
run "Package fetched (1.0-1 -> (unknown))" "$P/other-package'}" --check
run "Package fetched (1.0-1 -> 2.0-1)" "$P/other-package'}"
asked 2
run "downloading https://localhost:8444/none" "$P/none'}"
if grep hidden <<<"$out"; then fail "showed a password"; fi
run "1 changed" "$P/none', ensure='absent'}"
echo "  a package from an address ok"

# What fails changes nothing, and a password in the address is not shown.
run "is not the file expected" "$F/tool-1', sha256='$(sha app-1.tar.gz)'}"
run "downloading" "$F/short/tool-1'}"
run "validation failed" "$F/tool-1', validate='grep -q 2 %s'}"
run "https://localhost:8444/none failed" "${F/localhost/ann:hidden@localhost}/none'}"
out=$(caravel apply /tmp/t.cvl --output json 2>&1) && fail "a missing file was downloaded"
! grep -q hidden <<<"$out" || { echo "$out"; fail "shows a password"; }
run "details hidden" "$F/none', sensitive=true}"
holds "version 2"
# With sha256, only the content counts.
: >/tmp/a/requests
run "0 changed" "$F/none', sha256='$(sha tool-2)'}"
asked 0
run "1 changed" "caravel.core.File{path='/opt/tool', source='http://localhost:8081/tool-1', sha256='$(sha tool-1)'}"
holds "version 1"
# Where a file came from is in the state folder. Without that, it is downloaded again.
rm /var/lib/caravel/state/downloads.json
run "1 changed" "$F/tool-1'}"
run "0 changed" "$F/tool-1'}"
rm /var/lib/caravel/state/downloads.json
run "1 changed" "$F/tool-1'}"
[ "$(stat -c %a /var/lib/caravel/state/downloads.json)" = 600 ] || fail "others can read the addresses"
[ -z "$(ls -A /opt /var/tmp | grep -i '^\.\(caravel\|tmp\)')" ] || fail "left temporary files"
rm /opt/tool
echo "  downloading a File ok"
# Once it is unpacked, the server is not needed again.
run "1 changed" "$T'http://localhost:8081/app-2.tar.gz', sha256='$(sha app-2.tar.gz)'}"
kill $secure $plain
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
