# Security

## Report a vulnerability

Please do not open a public issue for a vulnerability, as everybody can read it before there is a fix.

Report it in private instead: open the tab [Security](https://github.com/caravel-io/caravel/security) of this repository, and choose **Report a vulnerability**. Only the people who maintain Caravel can see what you write there.

It helps if the report has:

- the version, from `caravel --version` or `caravel-server --version`, and the system that it runs on
- what somebody can do with it, and what they need for that, such as an account on the host
- the steps or a manifest to see it happen

Leave out real passwords, keys and names of hosts.

## Versions that get fixes

Caravel is in early development, and there is no fixed period yet in which a version gets fixes. Before you report something, please try it with the [latest release](https://github.com/caravel-io/caravel/releases).

## What Caravel does on a host

The page [Security](https://caravel-io.github.io/caravel/guide/security/) in the book describes who can do what, what runs as root, which connections a host makes, and what is recorded.
