# The server in Docker Compose

This runs `caravel-server` in a container, with [Caddy](https://caddyserver.com) in front of the web GUI. Caddy gets a certificate that browsers
trust, and renews it. It replaces [Installing the server](installation.md).

| Port | Goes to | For |
|---|---|---|
| 443 and 80 | Caddy | The web GUI. Port 80 is for getting the certificate, and sends browsers to 443 |
| 9140 | `caravel-server` | Hosts, `caravel validate --server`, and publishing and downloading modules |

Hosts do not go through Caddy. They and the server recognize each other by their certificates, so nothing in between may end the
encrypted connection.

There can be only one `server` container, as its database is a file.

## The files

You need Docker with Compose, and a name for the server, here `caravel.example.org`. Make a folder with these three files.

`Dockerfile` installs the package of the server. There is no ready-made image yet:

```dockerfile
FROM debian:13-slim
ARG VERSION
ARG TARGETARCH
ADD https://github.com/caravel-io/caravel/releases/download/v${VERSION}/caravel-server_${VERSION}-1_${TARGETARCH}.deb /tmp/caravel-server.deb
RUN dpkg -i /tmp/caravel-server.deb \
  && rm /tmp/caravel-server.deb \
  && install -d -o caravel-server -g caravel-server -m 700 /var/lib/caravel-server
ENTRYPOINT ["caravel-server"]
CMD ["run"]
```

`compose.yaml`:

```yaml
services:
  server:
    build:
      context: .
      args:
        VERSION: 0.4.0
    restart: unless-stopped
    ports:
      - "9140:9140"
    volumes:
      - ./config:/etc/caravel
      - data:/var/lib/caravel-server

  caddy:
    image: caddy:2
    restart: unless-stopped
    ports:
      - "80:80"
      - "443:443"
    volumes:
      - ./Caddyfile:/etc/caddy/Caddyfile:ro
      - caddy:/data

volumes:
  data:
  caddy:
```

`Caddyfile`:

```text
caravel.example.org {
	log

	reverse_proxy https://server:9141 {
		header_up Host {host}
		transport http {
			tls_insecure_skip_verify
		}
	}
}
```

- `log` writes a line for each request, with the address of the browser. `docker compose logs caddy` shows them.
- `header_up` passes on the name that the browser asked for. The server refuses forms without it.
- `tls_insecure_skip_verify` accepts the certificate that the server made for itself. This connection stays in the network that Compose makes for
  these two containers. Do not add other containers to it.

Caddy does the following without a line for it:

- It sends browsers from `http://` to `https://`, with a permanent redirect (308).
- It gets the certificate and renews it. See [Certificates with ACME](#certificates-with-acme).
- It passes on `X-Forwarded-For`, with the address of the browser, `X-Forwarded-Proto` and `X-Forwarded-Host`. What a browser sends under these names is
  replaced. `caravel-server` does not read them.

## Start it

Make the CA, the pre-shared key and the settings, once:

```sh
docker compose run --rm server init caravel.example.org
```

```text
created the CA, valid until 2036, fingerprint 9c1e-52d0-7b7a-0f43-e8c2-61fd-3a90-b514
created the pre-shared key, /var/lib/caravel-server/psk
created /etc/caravel/server.toml
```

The [settings](../reference/server-toml.md) are in `config/server.toml` in your folder, and belong to root. Nothing has to be changed there.

Then start both:

```sh
docker compose up -d
```

All commands of `caravel-server` run in the container:

```sh
docker compose exec server caravel-server admins add ada
docker compose exec server caravel-server psk show
```

`admins add` prints a link to choose a password. **Leave out `:9141`** when you open it, as browsers go through Caddy:

```text
https://caravel.example.org:9141/welcome/5b0e...    what it prints
https://caravel.example.org/welcome/5b0e...         what to open
```

It also prints the fingerprint of a certificate, which you do not need here, as browsers get that of Caddy. Go on with [letting a host join](first-steps.md#let-a-host-join).

## Certificates with ACME

ACME is how Caddy gets its certificate. **With a public name**, there is nothing to set: Caddy uses Let's Encrypt. The name must
lead to this machine, and ports 80 and 443 must be reachable from the internet. To hear about problems, give an address at the top of the
`Caddyfile`:

```text
{
	email admins@example.org
}
```

**With an ACME server of your own**, such as step-ca, or that of another provider, give its address:

```text
{
	email admins@example.org
	acme_ca https://ca.example.org/acme/acme/directory
	acme_ca_root /etc/caddy/acme-root.pem
}
```

`acme_ca_root` is the root certificate of that CA, and only needed if the CA is not one that everybody trusts. Put the file next to the
`Caddyfile`, and add it to the `volumes` of `caddy`:

```yaml
      - ./acme-root.pem:/etc/caddy/acme-root.pem:ro
```

If the provider gave you a key for your account (EAB), add it to the same block:

```text
	acme_eab {
		key_id KEY_ID
		mac_key MAC_KEY
	}
```

After a change, restart Caddy, and see whether it got the certificate:

```sh
docker compose restart caddy
docker compose logs caddy | grep obtained
```

**Without ACME**, put `tls internal` in the block of `caravel.example.org`. Caddy then makes the certificate itself, and browsers warn about it.

## What is different

- For the server, all browsers have the address of Caddy. The [audit log](access.md#who-did-what) shows that address, and the log of Caddy has the
  real one. Everyone shares the limit of 10 tries to sign in within a minute.
- The audit log says `root` for every command that runs in the container, whoever ran it.
- `docker compose logs server` has the log, not the journal.

## Back it up and upgrade it

The server goes on working while you make a [backup](maintenance.md#back-it-up):

```sh
(umask 077; docker compose exec -T server \
  caravel-server backup - > caravel-server.tar.gz)
```

Keep the file as safe as a root password, as whoever has it can pose as your server. To restore it, in a folder with the same three files and without the old
data:

```sh
docker compose run --rm -T --cap-add CHOWN --cap-add FOWNER \
  --entrypoint tar server -xz -C / < caravel-server.tar.gz
docker compose up -d
```

`CHOWN` and `FOWNER` let `tar` give the files to the user `caravel-server`, also if you [hardened](#harden-it) the container.

To upgrade, change `VERSION` in `compose.yaml`, and run:

```sh
docker compose up -d --build
```

**`docker compose down -v` deletes the data**, with the CA. Without `-v`, it is kept.

## Harden it

The container starts as root, and the server then becomes the user `caravel-server` for good. These lines are not needed to run it. They limit what
someone could do who broke into the container. Add them to `server` in `compose.yaml`:

```yaml
    read_only: true
    security_opt:
      - no-new-privileges:true
    cap_drop:
      - ALL
    cap_add:
      - DAC_OVERRIDE
      - SETGID
      - SETUID
```

| Setting | What it does |
|---|---|
| `read_only` | Nothing in the container can be changed, apart from the two `volumes` |
| `no-new-privileges` | No process can gain rights later, such as with a setuid program |
| `cap_drop` | Takes away the special rights (capabilities) that Docker gives to root in a container |
| `cap_add` | Gives back three of them. `SETUID` and `SETGID` are for becoming `caravel-server`, and `DAC_OVERRIDE` lets `init` write to `config` if that folder belongs to you |

Then run `docker compose up -d` again.
