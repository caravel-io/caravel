# Summary

# Caravel

[Introduction](introduction.md)

## Getting started

- [Installation](guide/installation.md)
- [Supported systems](guide/supported-systems.md)
- [Your first manifest](guide/first-manifest.md)
- [Setting up your editor](guide/editor.md)
- [Coming from other tools](guide/other-tools.md)
- [Coming from Puppet](guide/from-puppet.md)
- [Coming from Ansible](guide/from-ansible.md)
- [Coming from scripts](guide/from-scripts.md)
- [Terms](guide/terms.md)

## The Caravel guide

- [About the Caravel guide](guide/caravel-guide.md)
- [1: A web server](guide/tutorial.md)
- [2: From one file to a project](guide/tutorial-project.md)
- [3: Secrets](guide/tutorial-secrets.md)
- [4: The agent](guide/tutorial-agent.md)
- [5: Several servers](guide/tutorial-servers.md)
- [6: A second role](guide/tutorial-roles.md)
- [7: Secrets for several servers](guide/tutorial-shared-secrets.md)
- [8: Operating your servers](guide/tutorial-operations.md)

## Writing manifests

- [The manifest language](guide/language.md)
- [Resources](guide/resources.md)
- [Handles](guide/handles.md)
- [Extras](guide/extras.md)
- [Reacting to changes](guide/reacting.md)
- [Handling failures](guide/failures.md)
- [Facts](guide/facts.md)
- [Templates](guide/templates.md)
- [Data](guide/data.md)
- [Secrets](guide/secrets.md)
- [Organizing a project](guide/projects.md)
- [Linting and formatting](guide/linting.md)
- [Roles and profiles](guide/roles.md)
- [SELinux](guide/selinux.md)

## Running Caravel

- [Running safely](guide/running-safely.md)
- [Security](guide/security.md)
- [File history and undo](guide/history.md)
- [Running as an agent](guide/agent.md)
- [Settings of a machine](guide/settings.md)
- [Troubleshooting](guide/troubleshooting.md)

## Modules

- [Your first module](guide/tutorial-module.md)
- [A module in Rust](guide/tutorial-rust-module.md)
- [Using modules](guide/using-modules.md)
- [Writing modules](guide/modules.md)
- [Deploying your modules](guide/deploying-modules.md)

## CI/CD

- [Checking on your computer](guide/tutorial-checking.md)
- [Checking with GitHub Actions](guide/tutorial-ci.md)

## Reference

### Core resources

- [Archive](reference/archive.md)
- [AuthorizedKey](reference/authorizedkey.md)
- [Cron](reference/cron.md)
- [Exec](reference/exec.md)
- [File](reference/file.md)
- [FileLine](reference/fileline.md)
- [GitRepo](reference/gitrepo.md)
- [Group](reference/group.md)
- [Mount](reference/mount.md)
- [Package](reference/package.md)
- [PackageRepo](reference/packagerepo.md)
- [SelinuxBoolean](reference/selinuxboolean.md)
- [SelinuxLabel](reference/selinuxlabel.md)
- [SelinuxPort](reference/selinuxport.md)
- [Service](reference/service.md)
- [Sysctl](reference/sysctl.md)
- [Timer](reference/timer.md)
- [User](reference/user.md)

### Extras

- [FileBlock](reference/extras/fileblock.md)
- [IniSetting](reference/extras/inisetting.md)
- [JsonSetting](reference/extras/jsonsetting.md)
- [KernelModule](reference/extras/kernelmodule.md)
- [KnownHost](reference/extras/knownhost.md)
- [LogRotate](reference/extras/logrotate.md)
- [SudoRule](reference/extras/sudorule.md)
- [Tidy](reference/extras/tidy.md)

### Commands and files

- [Command line](reference/cli.md)
- [Facts](reference/facts.md)
- [Caravel.toml](reference/caravel-toml.md)
- [secrets.toml](reference/secrets-toml.md)
- [Machine settings](reference/config-toml.md)
- [Run report](reference/report.md)

## Tech dives

- [The life of a resource](guide/life-of-a-resource.md)
- [Your code runs twice](guide/code-runs-twice.md)
- [Writing files safely as root](guide/how-files-are-written.md)
- [Secrets without a secrets server](guide/secrets-without-a-server.md)
- [One comment, six places](guide/one-comment.md)
- [Modules that can't take Caravel down](guide/modules-as-programs.md)

## Appendix

- [Working with AI assistants](guide/ai-assistants.md)

# Caravel server

- [Introduction](server/introduction.md)

## Setting it up

- [Installing the server](server/installation.md)
- [First sign-in and first host](server/first-steps.md)
- [The server in Docker Compose](server/docker.md)

## Hosts

- [Adding and removing hosts](server/hosts.md)
- [Hosts, reports and packages](server/viewing.md)
- [Connection problems of hosts](server/troubleshooting.md)

## Administration

- [The web GUI](server/web.md)
- [Certificates with ACME](server/acme.md)
- [Sign in with OpenID Connect](server/oidc.md)
- [Accounts and the audit log](server/access.md)
- [Backups and upgrades](server/maintenance.md)

## Working with all hosts

- [Checking code for all hosts](server/validate.md)
- [Keeping modules on the server](server/modules.md)
- [Installing and upgrading Caravel on hosts](server/versions.md)
- [Commands on hosts](server/commands.md)

## Reference

- [Command line of the server](reference/server-cli.md)
- [Server settings](reference/server-toml.md)

## Tech dives

- [Trusting a server you've never met](server/trusting-a-server.md)
- [Run it once, or not at all](server/run-it-once.md)
- [An upgrade that tries itself first](server/upgrade-that-tries-itself.md)
- [A search box that runs code](server/search-box-that-runs-code.md)
