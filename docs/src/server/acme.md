# Certificates with ACME

ACME is how a program gets a certificate that browsers trust, and renews it, without anybody doing anything. Let's Encrypt works this way, and so
does a CA of your own, such as step-ca.

`caravel-server` does not speak ACME itself. Put [Caddy](https://caddyserver.com) in front of the web GUI, which does. Browsers then go to Caddy, on port 443, and
Caddy passes on what they ask.

This is only about the web GUI. Hosts do not use this certificate: they connect to port 9140, with certificates from the CA of the server itself. Do not
put Caddy in front of that port.

## Set up Caddy

With Docker Compose, Caddy is there already, and its settings are in the `Caddyfile` beside `compose.yaml`. See [The server in Docker Compose](docker.md).

If you installed the package, [install Caddy](https://caddyserver.com/docs/install) on the server, and write this to `/etc/caddy/Caddyfile`, with the name of your server:

```text
caravel.example.org {
	log

	reverse_proxy https://localhost:9141 {
		header_up Host {hostport}
		transport http {
			tls_insecure_skip_verify
		}
	}
}
```

- `header_up` passes on the name that the browser asked for. The server refuses forms without it.
- `tls_insecure_skip_verify` accepts the certificate that the server made for itself. This connection does not leave the machine.

Then have the web GUI listen only on this machine, so that everybody goes through Caddy. In `/etc/caravel/server.toml`:

```toml
[web]
address = "127.0.0.1"
```

Restart both:

```sh
sudo systemctl restart caravel-server caddy
```

The web GUI is now at `https://caravel.example.org`. The links that `admins add` and `admins reset` print still have `:9141` in them: leave that out. If people [sign in with
OpenID Connect](oidc.md), set `back` in `[web.oidc]` to `https://caravel.example.org/sign-in/oidc/done`.

For the server, all browsers now have the address of Caddy, and share the limit of 10 tries to sign in within a minute. The log of Caddy has their real
addresses.

## With Let's Encrypt

There is nothing to set. The name must lead to this machine, and ports 80 and 443 must be reachable from the internet. To hear about problems, give an
address at the top of the `Caddyfile`:

```text
{
	email admins@example.org
}
```

## With an ACME server of your own

Give the address of your ACME server, or that of another provider, at the top of the `Caddyfile`:

```text
{
	email admins@example.org
	acme_ca https://ca.example.org/acme/acme/directory
	acme_ca_root /etc/caddy/acme-root.pem
}
```

`acme_ca_root` is the root certificate of that CA, and only needed if the CA is not one that everybody trusts. With Docker Compose, put the file next to
the `Caddyfile`, and add it to the `volumes` of `caddy`:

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

## Check the certificate

After a change, restart Caddy, and look for the certificate in its log.

With Docker Compose:

```sh
docker compose restart caddy
docker compose logs caddy | grep obtained
```

With the package:

```sh
sudo systemctl restart caddy
sudo journalctl -u caddy | grep obtained
```

If a browser says `ERR_SSL_PROTOCOL_ERROR` and offers no way to go on, Caddy has no certificate for this name. Either the name in the `Caddyfile` is not the one
that you opened, or Caddy could not get a certificate, and its log says why.

## Use your own certificate

Put `tls internal` in the block of your server, and Caddy makes the certificate itself:

```text
caravel.example.org {
	tls internal
	log
```

Browsers warn about it. That is enough to [try the server on your own computer](docker.md#try-the-server-on-your-own-computer).

If you have the files of a certificate already, or another tool that renews them, you need no Caddy:
[set them in `server.toml`](web.md#certificate-of-the-web-gui).
