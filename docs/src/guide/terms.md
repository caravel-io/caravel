# Terms

These are the words that the book uses without explaining them each time.

## Words of Caravel

| Word | Meaning |
|---|---|
| Admin | A person who can read and change all [secrets](secrets.md) of a project. An admin of a Caravel server is something else: an account that can [run commands on the hosts](../server/access.md) |
| Agent | [Caravel as a service](agent.md), which applies your code again and again |
| Caravel server | [A program of its own](../server/introduction.md), which you can add to see the reports of all hosts in one place and to run commands on them. Not every project needs one |
| Check mode | A run with [`--check`](running-safely.md#preview-changes-with---check-and---diff), which shows what would change and changes nothing. Other tools call this a dry run |
| Core | The [resources](resources.md) for what most hosts need, such as `File` and `Package`. Their names begin with `caravel.core` |
| Data | [Values](data.md) such as names and ports, in files of their own, so that the code stays the same when they change |
| Declaration | A resource with its parameters in your code, such as `caravel.core.File{ ... }` |
| Extras | [Resources for convenience](extras.md) that come with Caravel, beside those of core |
| Fact | [Something that Caravel finds out about the host](facts.md), such as its operating system |
| Guard | A condition of an [`Exec`](resources.md#commands-with-exec), such as `unless`, that says when it has nothing to do |
| Handle | [What a declaration gives back](handles.md), so that later lines can refer to it |
| Host | A machine that Caravel sets up |
| Join | What a host does to be [managed by a Caravel server](../server/hosts.md) |
| Luau | [The language of manifests](language.md). It is a dialect of Lua, and where the book says Lua, it means Luau |
| Manifest | A file ending in `.cvl` that describes a host, or a part of it |
| Module | [Resources that you or others add](using-modules.md) to Caravel |
| Parameter | What you set in a declaration, such as `path` or `mode` |
| Profile | [A manifest that sets up one thing completely](roles.md), such as a web server |
| Project | [A folder](projects.md) of manifests, templates and data that belong together |
| Property | What a handle can tell you, such as `changed` or the `version` of a package |
| Report | [The record of one run](../reference/report.md), as JSON |
| Resource | One thing to manage, such as a file, a package, a service or a user |
| Role | [What a host is for](roles.md): a manifest that lists its profiles. Each host has one |
| Run | One time that Caravel goes through a manifest |
| Template | [A text with gaps](templates.md) that your code fills in |

## Words of Linux

| Word | Meaning |
|---|---|
| journal | The log of systemd. `journalctl -u nginx` shows what the service `nginx` wrote |
| mode | Who can read, change and run a file, as a number such as `0644`. See [Files](resources.md#files) |
| package index | The list of packages that apt or dnf can install, which it gets from its mirrors |
| reload, restart | A service that reloads reads its settings again and goes on working. One that restarts stops first, so it is gone for a moment |
| root | The user who may do everything on a machine. `sudo` runs one command as root |
| service | A program that runs in the background, such as a web server |
| service account | A user for a program, and not for a person |
| systemd | The part of Linux that starts services, and keeps them running |
| umask | What a shell takes away from the mode of new files. With `022`, only their owner can change them |
| unit | The file in which systemd has a service, a timer or a mount, such as `nginx.service` |

## Words about keys

| Word | Meaning |
|---|---|
| public key, private key | Two halves that belong together. You can give the public one to anybody. The private one stays where it was made, as it opens what the public one locked, or proves who you are |
| deploy key | An SSH key for one repository, which often can only read it |
| fingerprint | A short text made from a key, for comparing two keys by eye |
| hash, checksum | A short text made from a file or a password. If the file changes, so does the hash. SHA-256 is one kind |
| host key | The SSH key of a server. It shows that you have reached the right one. This is another key than that of a host for [secrets](secrets.md#access-to-secrets) |
| `known_hosts` | The file in which SSH keeps the host keys of servers that you trust |
