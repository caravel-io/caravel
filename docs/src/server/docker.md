# The server in Docker Compose

This runs `caravel-server` in a container, with [Caddy](https://caddyserver.com) in front of the web GUI. Caddy gets a certificate that browsers
trust, and renews it. It replaces [Installing the server](installation.md).

| Port | Goes to | For |
|---|---|---|
| 443 and 80 | Caddy | The web GUI. Port 80 is for getting the certificate, and sends browsers to 443 |
| 9140 | `caravel-server` | Hosts, `caravel validate`, and publishing and downloading modules |

Hosts do not go through Caddy. They and the server recognize each other by their certificates, so nothing in between may end the
encrypted connection.

There can be only one `server` container, as its database is a file.

## Files for Docker Compose

You need Docker with Compose, and a name for the server, here `caravel.example.org`. Make a folder with these two files.

`compose.yaml`:

```yaml
services:
  server:
    image: ghcr.io/caravel-io/caravel-server:0.9.0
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
		header_up Host {hostport}
		transport http {
			tls_insecure_skip_verify
		}
	}
}
```

- `log` writes a line for each request, with the address of the browser. `docker compose logs caddy` shows them.
- `header_up` passes on the name that the browser asked for. The server refuses forms without it.
- `tls_insecure_skip_verify` accepts the certificate that the server made for itself. This connection stays in the network that Compose makes for these two containers, and no other container should be in it.

Caddy does the following without a line for it:

- It sends browsers from `http://` to `https://`, with a permanent redirect (308).
- It gets the certificate and renews it. With a public name, there is nothing to set. For everything else, see
  [Certificates with ACME](acme.md).
- It passes on `X-Forwarded-For`, with the address of the browser, `X-Forwarded-Proto` and `X-Forwarded-Host`. What a browser sends under these names is
  replaced. `caravel-server` does not read them.

The image is for x86_64 and aarch64. It is Debian with the package `caravel-server`, and nothing else. This is its
[`Dockerfile`](https://github.com/caravel-io/caravel/blob/main/packaging/server/Dockerfile), if you want to build your own.

## Start the server

Make the CA, the pre-shared key and the settings, once:

```sh
docker compose run --rm server init caravel.example.org
```

```text
created the CA, valid until 2036, fingerprint 9c1e-52d0-7b7a-0f43-e8c2-61fd-3a90-b514
created the pre-shared key, /var/lib/caravel-server/psk
created the account admin
created /etc/caravel/server.toml
admin can set a password here, once and within a day:
  https://caravel.example.org:9141/welcome/5b0e...
the browser warns about the certificate, which has this SHA-256 fingerprint:
  3E:9A:51:...
```

The [settings](../reference/server-toml.md) are in `config/server.toml` in your folder, and belong to root. Nothing has to be changed there.

Then start both:

```sh
docker compose up -d
```

All commands of `caravel-server` run in the container:

```sh
docker compose exec server caravel-server admins reset admin
docker compose exec server caravel-server psk show
```

`init` printed a link to choose the password of the account `admin`, and `admins reset` makes a new one. **Leave out `:9141`** when you open it, as browsers go through Caddy. If the name does not lead to this machine yet,
see [Try the server on your own computer](#try-the-server-on-your-own-computer):

```text
https://caravel.example.org:9141/welcome/5b0e...    what it prints
https://caravel.example.org/welcome/5b0e...         what to open
```

They also print the fingerprint of a certificate, which you do not need here, as browsers get that of Caddy. Go on with [letting a host join](first-steps.md#let-a-host-join).

## Try the server on your own computer

There, `caravel.example.org` leads nowhere, and no CA gives you a certificate for it. Put
`tls internal` in the `Caddyfile`, so that Caddy makes the certificate itself:

```text
caravel.example.org {
	tls internal
	log
```

Restart Caddy with `docker compose restart caddy`. Then have your computer look for the name at itself, with a line in its `/etc/hosts`:

```sh
echo "127.0.0.1 caravel.example.org" | sudo tee -a /etc/hosts
```

Open the link without `:9141`, and accept the warning about the certificate. The name has to be the same in the `Caddyfile`, in `/etc/hosts` and in the link.

## Differences from a normal installation

- For the server, all browsers have the address of Caddy. The [audit log](access.md#the-audit-log) shows that address, and the log of Caddy has the
  real one. Everyone shares the limit of 10 tries to sign in within a minute.
- The audit log says `root` for every command that runs in the container, whoever ran it.
- `docker compose logs server` has the log, not the journal.

## Back up and upgrade the container

The server goes on working while you make a [backup](maintenance.md#back-up-the-server):

```sh
(umask 077; docker compose exec -T server \
  caravel-server backup - > caravel-server.tar.gz)
```

Keep the file as safe as a root password, as whoever has it can pose as your server. To restore it, in a folder with the same two files and without the old
data:

```sh
docker compose run --rm -T --cap-add CHOWN --cap-add FOWNER \
  --entrypoint tar server -xz -C / < caravel-server.tar.gz
docker compose up -d
```

`CHOWN` and `FOWNER` let `tar` give the files to the user `caravel-server`, also if you [hardened](#harden-the-container) the container.

To upgrade, change the version of `image` in `compose.yaml`, and run:

```sh
docker compose pull
docker compose up -d
```

Run the same two commands now and then without changing the version. The image of each latest version is made again every week, with the security fixes of Debian.

**`docker compose down -v` deletes the data**, with the CA. Without `-v`, it is kept.

## Harden the container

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
