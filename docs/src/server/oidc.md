# Sign in with OpenID Connect

People can sign in to the [web GUI](web.md) with the accounts of your organization, if it has a provider that speaks OpenID Connect, such as
Keycloak, Authentik or Microsoft Entra ID. The groups that somebody is in there decide what they may do here:

```toml
# /etc/caravel/server.toml
[web.oidc]
issuer = "https://login.example.org/realms/main"
client = "caravel"
secret_file = "/etc/caravel/oidc-secret"
label = "Example University"

[web.oidc.groups]
linux-admins = "admin"
helpdesk = "viewer"
```

The page to sign in then has a link "Sign in with Example University" above the form for a password.

## Set it up

At the provider, register `caravel-server` as a confidential web application with this address to go back to:

```text
https://caravel.example.org:9141/sign-in/oidc/done
```

The name is the first of `names` in `server.toml`, and the port is that of the web GUI. If people use another address, such as through a proxy, set
`back` below `[web.oidc]` to that one, with the same path.

The provider gives you an ID for `client` and a secret. Write the secret to a file that only the server can read:

```sh
sudo install -m 640 -o root -g caravel-server /dev/null /etc/caravel/oidc-secret
sudo nano /etc/caravel/oidc-secret
```

Add `[web.oidc]` to `/etc/caravel/server.toml`, and start the server again:

```sh
sudo systemctl restart caravel-server
```

[The reference](../reference/server-toml.md) has all keys.

### Groups

The provider has to put the groups into the ID token, as a list in the claim `groups`. Most do not do so by themselves:

| Provider | What to do |
|---|---|
| Keycloak | Add a mapper of the type "Group Membership" to the client, with `groups` as the name of the claim, and "Add to ID token" on. With "Full group path" on, a group is called `/linux-admins` |
| Authentik | Its scope `profile` has the groups already |
| Entra ID | Add the claim "groups" under "Token configuration". The groups are IDs such as `4a1c...`, so write those in `[web.oidc.groups]`. Whoever is in more than 200 groups gets none, so choose "Groups assigned to the application" |
| Google | It does not send groups, so it does not work with Caravel |

If the claim has another name, set `claim`. If the provider only sends it for a scope of its own, add that to `scopes`.

Names of groups must be exactly the same, with upper and lower case. Whoever is in several gets the role that may do more, and whoever is in none cannot sign in.

## Accounts

The first time that somebody signs in, they get an account here, with the name that the provider sends as `preferred_username`, or else their mail address. It keeps
that name. `caravel-server admins` lists it, with `at the provider` instead of a password:

```text
NAME   ROLE    PASSWORD         LAST SIGN-IN
ada    admin   set              2 h ago
grace  viewer  at the provider  5 min ago
```

- The role is set anew at every sign-in. Whoever is in no group any more is refused, and their account is removed.
- A session that is open goes on when somebody loses their group or is locked at the provider, for up to 12 hours. An admin can run commands as root on all hosts until then. `sudo caravel-server admins remove grace` ends it at once. If they still are in a group,
  they can sign in again.
- An account that was made with `admins add` is never the same as one of the provider. If both have the same name, the person from the provider is refused, until you remove the other one.
- A second factor is for the provider to ask for.

Keep one account with a password, for when the provider cannot be reached.

## If it does not work

The log of the server says why, as the page does not tell strangers: `sudo journalctl -u caravel-server`.

| Message | What to do |
|---|---|
| `the provider calls itself "..."` | Write `issuer` exactly like that, also with or without a `/` at the end |
| `answered 401 Unauthorized invalid_client` | `client` or the secret is wrong |
| `answered 400 Bad Request invalid_grant` | Often the clocks differ, or somebody loaded the last page again. Sign in again |
| `NoRole` | The person is in none of the groups in `[web.oidc.groups]`, or the provider does not send them |
| `invalid peer certificate: UnknownIssuer` | The provider has a certificate of a CA that this system does not trust. Name the file with the CA as `ca` |
| `CaUsedAsEndEntity` | The certificate of the provider is itself that of a CA, as `openssl req -x509` makes it. Give the provider one that is signed by a CA |
