# Sign in with OpenID Connect

People can sign in to the [web GUI](web.md) with the accounts of your organization, if it has a provider that speaks OpenID Connect. What the
provider says about somebody decides whether they are an `admin` or a `viewer` here. The page to sign in then has a link such as "Sign in with Example
University" above the form for a password. The accounts of `caravel-server admins` keep working beside it.

- [Microsoft Entra ID](#microsoft-entra-id)
- [Okta](#okta)
- [Authentik](#authentik)
- [Google](#google)
- [Auth0](#auth0)
- [Any other provider](#any-other-provider)

An admin of the server can run commands as root on every host that joined. So whoever can give somebody the role `admin` at the provider, or
put them in a group that has it, decides who is root on your hosts.

## Settings for every provider

### The redirect address

The provider sends people back to this address after they signed in, and has to know it. It is often called redirect URI or callback URL:

```text
https://caravel.example.org:9141/sign-in/oidc/done
```

The name is the first of `names` in `server.toml`, and the port is that of the web GUI. If people use another address, such as through a proxy, set
`back` below `[web.oidc]` to that one, with the same path. It must be exactly the same at the provider and here.

### The client secret

The provider gives you an ID for the server, the client ID, and a secret. The ID goes into `server.toml`. The secret goes into a file of its own that only
the server can read:

```sh
sudo install -m 640 -o root -g caravel-server /dev/null /etc/caravel/oidc-secret
sudo nano /etc/caravel/oidc-secret
```

The server reads the file each time that it asks the provider, so a new secret needs no restart. A
[backup](maintenance.md) does not contain this file.

### Roles from the provider

Three settings can give somebody a role. You can use one of them, or several together:

| Setting | What it looks at |
|---|---|
| `roles_claim` | A claim that has the role itself, exactly `admin` or `viewer`. It has no default, as a claim called `roles` means something else at some providers |
| `[web.oidc.groups]` | The groups that somebody is in, by the claim that `groups_claim` names. Defaults to `groups` |
| `[web.oidc.users]` | The mail address, if the provider says that it is verified |

A claim is one thing that the provider says about somebody, such as their name. Whoever gets several roles has the one that may do more. Whoever gets none cannot sign in.
There is no setting that gives a role to everybody.

### Turn on OpenID Connect

After a change to `/etc/caravel/server.toml`, start the server again:

```sh
sudo systemctl restart caravel-server
```

[The reference](../reference/server-toml.md) has all keys of `[web.oidc]`.

## Microsoft Entra ID

You need an account that may register applications and assign people to them, such as one with the role Cloud Application Administrator.
The names of menus are those of the [Microsoft Entra admin center](https://entra.microsoft.com). Microsoft changes them now and then.

### Register the server

1. Go to **Entra ID** > **App registrations**, and select **New registration**.
2. Enter a name, such as `Caravel`. People see it when they sign in.
3. Under **Supported account types**, choose the one for a single tenant, which is yours. The server works with one tenant only.
4. Select **Register**.
5. The page **Overview** shows the **Application (client) ID** and the **Directory (tenant) ID**. Note both.
6. Go to **Manage** > **Authentication**, select **Add Redirect URI**, choose the platform **Web**, and enter
   `https://caravel.example.org:9141/sign-in/oidc/done`, with the name and port of your server.

### Make a secret

1. In the same app registration, go to **Certificates & secrets** > **Client secrets**, and select **New client secret**.
2. Enter a description, and choose when it expires.
3. Select **Add**, and copy what is in the column **Value** at once. Entra ID never shows it again. The **Secret ID** beside it is not the secret.
4. Write the value to `/etc/caravel/oidc-secret`, as [above](#the-client-secret).

A secret of Entra ID lasts two years at most. After it has expired, nobody can sign in through Entra ID, and those who are signed in are signed out within about two hours. Make a
new one before that day, and write it to the file. The local accounts are not affected.

### Make the roles

1. In the app registration, go to **Manage** > **App roles**, and select **Create app role**.
2. Fill in the form for admins:

   | Field | Value |
   |---|---|
   | Display name | `Caravel admin` |
   | Allowed member types | Users/Groups |
   | Value | `admin` |
   | Description | `Manages Caravel, and is root on all hosts` |

3. Select **Apply**, and do the same for viewers, with `viewer` as **Value**.

**Value** must be exactly `admin` or `viewer`, in lower case.

### Give the roles to people

1. Go to **Entra ID** > **Enterprise apps** > **All applications**, and select the application. This is another page than the app registration.
2. Go to **Users and groups**, and select **Add user/group**.
3. Choose people or groups, choose the role, and select **Assign**.

- Assigning a group needs a license for Entra ID P1 or P2. Without one, assign people.
- Only those who are in the group itself get the role. Those in a group inside that group do not.
- Under **Properties**, **Assignment required** set to Yes has Entra ID itself refuse everybody who is not assigned.

### Settings for Entra ID

```toml
# /etc/caravel/server.toml
[web.oidc]
name = "Entra ID"
issuer = "https://login.microsoftonline.com/<tenant ID>/v2.0"
client_id = "<application ID>"
client_secret_file = "/etc/caravel/oidc-secret"
roles_claim = "roles"
```

Write the ID of the tenant and not its name or `common`, as Entra ID calls itself by the ID. In the cloud for the US government, `issuer` begins with `https://login.microsoftonline.us/`, and in the one in China with
`https://login.partner.microsoftonline.cn/`.

This is all that is needed. Restart the server, and sign in.

### Groups instead of roles

The roles above are the better way, as they have no limit for the number of groups. If you want to use groups without assigning them to the application:

1. In the app registration, go to **Manage** > **Token configuration**, and select **Add groups claim**.
2. Choose **Security groups**, and save. **Groups assigned to the application** sends only the groups that are assigned under **Enterprise apps**. Then nested groups do not count.
3. Entra ID sends the IDs of groups and not their names. Each group shows its own as **Object ID**. Write those into the settings:

```toml
[web.oidc]
name = "Entra ID"
issuer = "https://login.microsoftonline.com/<tenant ID>/v2.0"
client_id = "<application ID>"
client_secret_file = "/etc/caravel/oidc-secret"

[web.oidc.groups]
"8bab1c86-8fba-33e5-2089-1d1c80ec267d" = "admin"
"032cb8e0-240f-4347-9120-6f33013e817a" = "viewer"
```

You can also use `roles_claim` and groups together.

### People in more than 200 groups

Entra ID puts at most 200 groups into a token. For somebody in more, it leaves all of them out and only says that there are too many. The server then asks
Microsoft Graph for the groups of this person. It needs a permission for that:

1. In the app registration, go to **API permissions**. If **User.Read** of Microsoft Graph is not in the list, select **Add a permission** > **Microsoft Graph** >
   **Delegated permissions** > **User.Read**.
2. If people in your tenant may not consent to permissions themselves, select **Grant admin consent**.
3. Ask for it in the settings:

```toml
[web.oidc]
scopes = [
  "openid",
  "profile",
  "email",
  "User.Read",
]
```

- Without the permission, such a person cannot sign in, and the log of the server says why. The server never goes on with only some of the groups.
- The server does not ask Microsoft Graph if `roles_claim` already makes somebody an `admin`.
- The server must be able to reach `https://graph.microsoft.com`, or `https://graph.microsoft.us` and `https://dod-graph.microsoft.us` for the US government, or
  `https://microsoftgraph.chinacloudapi.cn` for China.

### Mail addresses do not work with Entra ID

Do not use `[web.oidc.users]` with Entra ID. The mail address in a token of Entra ID can be changed, and Microsoft warns against giving rights by it. Entra ID does not say whether an
address is verified, with the claim `email_verified`. So the server never counts it, and somebody with only an entry there cannot sign in.

## Okta

1. In the Admin Console, go to **Applications**, and select **Create App Integration**. Choose **OIDC - OpenID Connect** and **Web Application**.
2. As **Grant type**, select **Authorization Code** and **Refresh Token**.
3. As **Sign-in redirect URI**, enter `https://caravel.example.org:9141/sign-in/oidc/done`.
4. Under the assignments, choose who may use the application, and save. The tab **General** has the client ID and the secret.
5. On the tab **Sign On**, edit **OpenID Connect ID Token**. As **Group claims filter**, leave the name `groups`, and choose which groups to send, such as **Matches regex** with `caravel-.*`.

```toml
[web.oidc]
name = "Okta"
issuer = "https://example.okta.com"
client_id = "<client ID>"
client_secret_file = "/etc/caravel/oidc-secret"
scopes = [
  "openid",
  "profile",
  "email",
  "groups",
]

[web.oidc.groups]
caravel-admins = "admin"
caravel-viewers = "viewer"
```

This uses the authorization server that belongs to the organization. For a custom one, `issuer` is `https://example.okta.com/oauth2/<its ID>`, such as `.../oauth2/default`. The claim with the groups is
then added under **Security** > **API** > the authorization server > **Claims**, for the ID token, and `scopes` only has `groups` if that server has such a scope.

## Authentik

1. In the admin interface, go to **Applications** > **Applications**, and select **New Application**. Note its slug, such as `caravel`.
2. As the type of the provider, choose **OAuth2/OIDC**, and as the type of the client, **Confidential**.
3. As the redirect URI, enter `https://caravel.example.org:9141/sign-in/oidc/done`.
4. Add the scope `offline_access` to the scopes of the provider, under its advanced protocol settings. Without it, there is no refresh token: see [How long a session lasts](#how-long-a-session-lasts).

The scope `profile` has the names of the groups in the claim `groups` already.

```toml
[web.oidc]
name = "Authentik"
issuer = "https://auth.example.org/application/o/caravel/"
client_id = "<client ID>"
client_secret_file = "/etc/caravel/oidc-secret"

[web.oidc.groups]
"linux admins" = "admin"
helpdesk = "viewer"
```

`caravel` in `issuer` is the slug, and the `/` at the end belongs to it. Since version 2025.10, Authentik says that no mail address is verified, unless you change that, so `[web.oidc.users]` does not work with it.

## Google

Google does not send groups or roles, so people are listed by their mail address:

1. In the [Google Cloud console](https://console.cloud.google.com/apis/credentials), choose or make a project of your organization.
2. Fill in the OAuth consent screen. With the user type **Internal**, only accounts of your organization can use it.
3. Select **Create Credentials** > **OAuth client ID**, with **Web application** as the type.
4. As the authorized redirect URI, enter `https://caravel.example.org:9141/sign-in/oidc/done`.

```toml
[web.oidc]
name = "Google"
issuer = "https://accounts.google.com"
client_id = "<client ID>"
client_secret_file = "/etc/caravel/oidc-secret"

[web.oidc.users]
"blackbeard@example.org" = "admin"
"mary@example.org" = "viewer"
```

- The name of the account here is the mail address.
- If a mail address is later given to someone else, they get the role that it has here. Take out who leaves.
- The server gets no refresh token from Google. A session ends when the access token does, but not before an hour. Then the person signs in again.

## Auth0

1. In the dashboard, go to **Applications** > **Applications**, select **Create Application**, and choose **Regular Web Applications**.
2. On the tab **Settings**, note the domain, the client ID and the client secret. As one of the **Allowed Callback URLs**, enter `https://caravel.example.org:9141/sign-in/oidc/done`.
3. Make the roles `admin` and `viewer` under the user management, and give them to people.
4. Auth0 does not send roles by itself. Create an [Action](https://auth0.com/docs/customize/actions) with the trigger **Login / Post Login**, and add it to that flow:

```js
exports.onExecutePostLogin = async (event, api) => {
  if (event.authorization) {
    api.idToken.setCustomClaim("https://caravel.example.org/roles", event.authorization.roles);
  }
};
```

```toml
[web.oidc]
name = "Auth0"
issuer = "https://example.us.auth0.com/"
client_id = "<client ID>"
client_secret_file = "/etc/caravel/oidc-secret"
login_claim = "nickname"
roles_claim = "https://caravel.example.org/roles"
```

- The `/` at the end of `issuer` belongs to it.
- Auth0 reserves short names of claims such as `roles` and `groups`, so the claim has an address as its name. It does not have to lead anywhere, and must be the same in both places.
- Without `login_claim`, the name of the account here is the mail address.
- The roles are those of the whole tenant. If other applications use a role `admin` too, whoever has it is an admin here. Then make roles with other names, and have the
  Action turn them into `admin` and `viewer`.

## Any other provider

### Requirements for the provider

- **OpenID Connect discovery over `https`**: a document at `<issuer>/.well-known/openid-configuration` that names all other addresses. A provider that only has OAuth 2.0, and no ID tokens, does not work.
- **The authorization code flow** (`response_type=code`).
- **A confidential client**, which is one with a secret. The server sends the secret in the header `Authorization` (`client_secret_basic`), or in the form (`client_secret_post`) if the
  provider lists only that. Certificates and signed tokens in place of a secret do not work.
- **PKCE** with `S256`. The server always sends it. A provider that does not know it has to ignore it, as the standard says.
- **Claims in the ID token or at the userinfo endpoint**: `sub`, a name, and at least one that gives a role.
- A certificate that this system trusts. Otherwise, name the file with its CA as `ca`.

### Register the server with the provider

Register the server as a web application, or as a confidential client, with these values:

| What it may be called | Value |
|---|---|
| Redirect URI, callback URL | `https://caravel.example.org:9141/sign-in/oidc/done` |
| Grant types | Authorization code and refresh token |
| Response type | `code` |
| Authentication of the client | By a secret |
| Scopes | `openid`, `profile`, `email`, `offline_access`, and that for groups or roles, if there is one |

Note the client ID and the secret.

### The discovery document

The documentation of the provider names the address, or shows the issuer. Have a look at the document:

```sh
curl https://login.example.org/.well-known/openid-configuration
```

| Key | What it is for |
|---|---|
| `issuer` | Write it to `issuer` in the settings, exactly as it is there, also with or without a `/` at the end |
| `scopes_supported` | Which scopes there are. One such as `groups` or `roles` has to be in `scopes`. If `offline_access` is listed, the server asks for it by itself |
| `claims_supported` | Which claims there may be. Many providers do not list all of them |
| `userinfo_endpoint` | If it is there, claims that are not in the ID token can come from there |
| `token_endpoint_auth_methods_supported` | Must have `client_secret_basic` or `client_secret_post`. If the key is missing, it is the first |

The server reads all other addresses there itself.

### Claims from the provider

The server looks for each claim in the ID token first. If the name or something that can give a role is missing there, it asks the userinfo endpoint. It never looks into the access token. Some providers put roles or groups only
there, and have a setting to add them to the ID token or to userinfo as well.

To see what arrives, write the settings with your best guess, and sign in. If that gives you no role, the log of the server has the names of all claims, and what was in those that
could have given a role:

```sh
sudo journalctl -u caravel-server --since -5min
```

```text
10.0.0.7 could not sign in as blackbeard (f3a1...): NoRole, the provider sent the claims aud, email, exp, groups, iss, sub; `groups` is ["/linux-admins","/staff"]
```

Here, the group is called `/linux-admins`, with a slash.

Claims can be in others. `realm_access.roles` finds the list in this one:

```json
{
  "realm_access": {
    "roles": ["admin", "staff"]
  }
}
```

A claim whose own name has dots, such as `https://example.org/roles`, is found by that name.

### Choose between the settings for roles

- **`roles_claim`**, if the provider can give people a role for this one application, or if you can have it write `admin` or `viewer` into a claim. Everything about the role is then in one place, at the provider. Make sure that
  the claim is only about this application: a role `admin` that is for the whole provider or for another program would count here too.
- **`[web.oidc.groups]`**, if your organization has groups that fit, and the provider can send them. Write each one exactly as it is sent.
- **`[web.oidc.users]`**, if the provider has neither, or for a few people. It must send `email` and `email_verified`, and people must not be able to set an address that is not theirs. An address
  that is not verified never counts.

### Example settings

```toml
[web.oidc]
name = "Example University"
issuer = "https://login.example.org"
client_id = "caravel"
client_secret_file = "/etc/caravel/oidc-secret"
login_claim = "preferred_username"
roles_claim = "realm_access.roles"
groups_claim = "groups"
scopes = [
  "openid",
  "profile",
  "email",
  "groups",
]

[web.oidc.groups]
"/linux-admins" = "admin"
"/helpdesk" = "viewer"

[web.oidc.users]
"blackbeard@example.org" = "admin"
```

Leave out what you do not need. `login_claim`, `groups_claim` and the first three scopes have these values without being set.

## Accounts from the provider

The first time that somebody signs in, they get an account here, with the name from `login_claim`, or else `preferred_username`, or else their mail address. It keeps
that name. It may have letters, digits, `-`, `_`, `.` and `@`. `caravel-server admins` lists it, with `at the provider` instead of a password:

```text
NAME        ROLE    PASSWORD         LAST SIGN-IN
blackbeard  admin   set              2 h ago
mary        viewer  at the provider  5 min ago
```

- The server knows people by the ID that the provider has for them (`sub`), and not by their name. If the name changes there, the account here stays the same.
- An account that was made with `admins add` is never the same as one of the provider. If both have the same name, the person from the provider is refused, until you remove the other one.
- `sudo caravel-server admins remove mary` ends their sessions at once. As long as the provider gives them a role, they can sign in again.
- A second factor is for the provider to ask for. With `login_prompt = "login"`, the server has the provider ask for the password at each sign-in, also if the person is signed in there already.

Keep one account with a password, for when the provider cannot be reached.

## How long a session lasts

`session` and `idle` [below `[web]`](web.md#how-long-a-session-lasts) hold for everyone. While somebody from the provider is signed in, the server also asks the provider again whether they may
still be, with a refresh token. It does so when the access token has run out, but at least every hour and at most every 5 minutes, at the next request of that person.

| What the provider says | What happens |
|---|---|
| All is as before | Nothing that the person would notice |
| They have another role now | It counts at once |
| They have no role any more | They are signed out everywhere, their account here is removed, and their commands end |
| It refuses, as they are locked, or their sign-in there was revoked | This session ends, and so do the [commands](web.md#commands) that they sent from the web GUI: what waits is canceled, and what runs is stopped |
| Nothing, or it has a problem, or the secret of the server has expired | The session goes on. If there is still no answer an hour after the first question was due, it ends |

- So somebody who is locked or loses their role at the provider can go on here for up to an hour, as long as the provider can be reached. To end it at once, use `caravel-server admins remove` as well.
- **Refresh tokens are only in the memory of the server.** They are never in the database, a backup or the log. So all people from the provider have to sign in again after the server was restarted. If they still are
  signed in at the provider, that is one click.
- The server only asks about people who are signed in. A command that waits for a host that is offline can still run after the person who sent it signed out and then lost their role. An admin can cancel it.
- Without a refresh token, the server cannot ask again. Then a session ends when its access token has run out, but not before an hour.
- Signing out here does not sign out at the provider.
- [Access tokens](access.md#access-tokens) go on working when the provider refuses their owner, unless `pause_tokens` or `tokens_need_sign_in` is set.
- **If you take `[web.oidc]` out, or change `issuer`, the access tokens of all people from the old provider are paused**, whatever these two settings say, as nobody can say any more who they are. Their commands end
  when the server starts again. Nothing is deleted: with the old settings back, the tokens work again, once their owner has signed in if these settings ask for that. `caravel-server tokens` and the web GUI say which tokens
  are paused, and why.

## Errors when signing in

The log of the server says why, as the page does not tell strangers: `sudo journalctl -u caravel-server`.

| Message | What to do |
|---|---|
| `the provider calls itself "..."` | Write `issuer` exactly like that, also with or without a `/` at the end |
| `answered 401 Unauthorized invalid_client` | `client_id` or the secret is wrong, or the secret has expired. For Entra ID, it must be the **Value** and not the **Secret ID** |
| `answered 400 Bad Request invalid_grant` | Often the clocks differ, or somebody loaded the last page again. Sign in again |
| `the provider said no: invalid_scope` | One of `scopes` does not exist at the provider, or the application may not use it |
| `NoRole` | Nothing gives the person a role. The rest of the line says [what the provider sent](#claims-from-the-provider) |
| `NameTaken` | An account of the server has this name. Remove it, or choose another claim as `login_claim` |
| `the provider sent no ...` | The claim with the name is missing. Set `login_claim` to one that is there |
| `cannot be a name here` | The name has characters that are not allowed. Set `login_claim` to another claim |
| `this person is in too many groups for the ID token` | Entra ID only: see [People in more than 200 groups](#people-in-more-than-200-groups) |
| `invalid peer certificate: UnknownIssuer` | The provider has a certificate of a CA that this system does not trust. Name the file with the CA as `ca` |
| `CaUsedAsEndEntity` | The certificate of the provider is itself that of a CA, as `openssl req -x509` makes it. Give the provider one that is signed by a CA |

If the provider shows an error page and does not send you back, compare the address to go back to: it has to be registered there exactly as [above](#the-redirect-address). The server does not see such an error.
