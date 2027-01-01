# About the Caravel guide

The Caravel guide teaches Caravel by using it. You begin with one small web server, and end with several servers that follow your
code, with their secrets, a load balancer, and what comes up from day to day.

You need to know how to open a terminal and edit a text file. The guide explains the rest when it comes up, also the Lua that manifests are
written in. If you have not used Caravel at all yet, [Your first manifest](first-manifest.md) takes five minutes and is a good way in.

## The eight tutorials

Each part builds on the ones before it, so do them in order. Together they take nearly four hours. After each part you have
something that works, so you can stop there and go on another day.

| Tutorial | What you have at the end | Time |
|---|---|---|
| [1: A web server](tutorial.md) | One manifest that sets up nginx and a page | 20 min |
| [2: From one file to a project](tutorial-project.md) | A project with data, templates, profiles and a role, in git | 20 min |
| [3: Secrets](tutorial-secrets.md) | An encrypted password in that project | 15 min |
| [4: The agent](tutorial-agent.md) | A machine that follows your code by itself | 15 min |
| [5: Several servers](tutorial-servers.md) | Two web servers that follow one git repository | 60 min |
| [6: A second role](tutorial-roles.md) | A load balancer that knows the web servers, and your first module | 30 min |
| [7: Secrets for several servers](tutorial-shared-secrets.md) | Secrets for a group and for one server, and a plan for a break-in | 40 min |
| [8: Operating your servers](tutorial-operations.md) | Practice in adding servers, trying changes and taking them back | 30 min |

If you are in a hurry, do 1, 2 and 4. After those you can manage one server with an agent.

## Requirements

- **For 1 to 4, one machine that you can throw away.** The easiest is [a container](installation.md#in-a-container-for-practice) on your own
  computer. A virtual machine or a small cloud server will do too. Never use a machine that matters, as you will break things on purpose.
- **For 5 to 8, Docker** on your own computer, as you make several machines there. If you have Docker, use it from the beginning.

## How to follow along

- Type the code yourself, or copy it piece by piece, and apply it after each step. Compare what you see with the output on the page. Times, the
  name of your machine and its system will differ.
- If something fails, read the message first: it names the file and the line. [Troubleshooting](troubleshooting.md) explains the common ones.
- Each part ends with what you learned, and with links to the pages that say everything about its subject. You do not need those pages to go on.

## Terms

These words come up in every part:

| Word | Meaning |
|---|---|
| Host | A machine that Caravel sets up |
| Manifest | A file ending in `.cvl` that describes a host |
| Resource | One thing to manage, such as a file, a package, a service or a user |
| Fact | Something Caravel knows about the host, such as its operating system |
| Handle | What a declaration gives back, so later lines can refer to it |
| Project | A directory of manifests, templates and data used together |

## After the guide

What you do next depends on what you need:

- Code that you want to use in several places goes in a module: [Your first module](tutorial-module.md).
- To find mistakes before they reach a server, [check your code on your computer](tutorial-checking.md) and [on GitHub](tutorial-ci.md).
- To see all your servers in one place, set up the [Caravel server](../server/introduction.md).
