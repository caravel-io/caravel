#!/usr/bin/env bash
# Runs as root inside a systemd test container: the program of a module in Rust, from a release on a web
# server. The program is a script here, as there is no Rust: only how it gets here matters.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/lib.sh"
export no_proxy=localhost NO_PROXY=localhost
if command -v apt-get >/dev/null; then
  apt-get install -y -q openssl python3 git >/dev/null 2>&1
else
  dnf install -y -q openssl python3 git >/dev/null 2>&1
fi
T=/tmp/releases
rm -rf $T /var/cache/caravel && mkdir -p $T/www/v1 $T/web/src $T/web/artifacts $T/project && cd $T
here=linux-$(uname -m)
git config --global user.name t && git config --global user.email t@example.org
git config --global init.defaultBranch main

# What `caravel module build` leaves in git.
printf '[package]\nname = "web"\n' >web/Cargo.toml
echo 'fn main() {}' >web/src/main.rs
cat >web/Caravel.toml <<'EOF'
[module]
name = "web"
artifacts = "https://localhost:8446/{tag}/{file}"
EOF
source=$(cd web && for f in src/main.rs Cargo.toml; do sha256sum $f; done | sed 's/  / /' | sha256sum | cut -d' ' -f1)
description() {
  cat >web/artifacts/description.json <<EOF
{"source": "$1", "protocol": 1, "kit": "0", "resources": [{"name": "Note", "timeout": 10, "actions": [],
 "params": {"type": "object", "properties": {"text": {"type": "string", "description": "x"}}, "required": ["text"]},
 "handle": {"type": "object", "properties": {}}}]}
EOF
}
description "$source"
cat >www/v1/web-$here <<'EOF'
#!/bin/sh
echo ran >>/tmp/releases/ran
case $(cat) in
  *eclare*) echo '{"answer": {"declared": {"name": "x", "keys": []}}}' ;;
esac
EOF
(cd www/v1 && sha256sum web-$here >web-SHA256SUMS)
(cd web && git init -q && git add . && git commit -qm one && git tag v1)

openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj /CN=localhost -addext subjectAltName=DNS:localhost \
  -keyout tls.key -out tls.crt 2>/dev/null
cat >serve.py <<'EOF'
import http.server, socketserver, ssl
class Server(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True
class Handler(http.server.SimpleHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def do_GET(self):
        with open("/tmp/releases/requests", "a") as log:
            log.write(self.path + "\n")
        super().do_GET()
server = Server(("localhost", 8446), Handler)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain("/tmp/releases/tls.crt", "/tmp/releases/tls.key")
server.socket = context.wrap_socket(server.socket, server_side=True)
server.serve_forever()
EOF
(cd www && exec python3 ../serve.py) >/dev/null 2>&1 & server=$!
trap 'kill $server 2>/dev/null || true' EXIT
for i in $(seq 51); do
  [ "$i" -le 50 ] || fail "the test web server did not start"
  (exec 3<>/dev/tcp/localhost/8446) 2>/dev/null && break
  sleep 0.1
done

cd project && touch Caravel.toml && echo 'caravel.web.Note{ text = "ahoy" }' >init.cvl
says "of the release v1: downloading" caravel module add $T/web --tag v1 # not a trusted certificate
[ ! -e Caravel.lock ] || fail "a failed add wrote the lock file"
if command -v update-ca-certificates >/dev/null; then
  cp $T/tls.crt /usr/local/share/ca-certificates/releases.crt && update-ca-certificates >/dev/null 2>&1
else
  cp $T/tls.crt /etc/pki/ca-trust/source/anchors/releases.crt && update-ca-trust
fi
says "it has binaries for $here" caravel module add $T/web --tag v1
grep -q "^$here = \"$(sha256sum $T/www/v1/web-$here | cut -d' ' -f1)\"" Caravel.lock || fail "no hash in Caravel.lock"
[ ! -e $T/ran ] || fail "adding a module ran its program"

# A host downloads its program once. This one answers nonsense, which shows that it was started.
rm -rf /var/cache/caravel && : >$T/requests
says "failed: web.Note" caravel apply .
[ -s $T/ran ] || fail "the program was not started"
[ "$(cat $T/requests)" = "/v1/web-$here" ] || { cat $T/requests; fail "expected one download"; }
says "failed: web.Note" caravel apply .
[ "$(wc -l <$T/requests)" = 1 ] || fail "downloaded again"
[ "$(stat -c '%U %a' /var/cache/caravel/artifacts)" = "root 700" ] || fail "others can look at the binaries"

# One that was replaced is not started.
rm -rf /var/cache/caravel $T/ran && echo '# more' >>$T/www/v1/web-$here
says "was replaced after its hash was written down" caravel apply .
says "was replaced after its hash was written down" caravel apply .
[ ! -e $T/ran ] || fail "started a program that was replaced"
[ -z "$(ls -A /var/cache/caravel/artifacts)" ] || fail "kept a program that was replaced"
# Nor one in the cache that another user could change.
git -C $T/web checkout -q v1
(cd $T/www/v1 && sed -i '$d' web-$here) && says "failed: web.Note" caravel apply .
rm -f $T/ran && chmod o+w /var/cache/caravel/artifacts/*
says "every user can change" caravel apply .
[ ! -e $T/ran ] || fail "started a program that every user can change"
cd / && rm -rf $T /var/cache/caravel
echo "  binaries from releases ok"
