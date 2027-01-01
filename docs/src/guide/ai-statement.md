# How Caravel was made with AI

Most of the code of Caravel, and most of this book, was written by an AI. What it does, and how, was decided by two people: Lucas Crownover and Patrick Mollman.

## Three years of ideas

We have been talking about this tool for more than three years: what we wanted from configuration management, what got in our way, and how it should feel to use. We had the design in our heads,
and never the time to build it. With the AI tools that exist now, we finally do.

So the code is new, and the ideas are not. The first commit is from December 2026.

We care about this project a great deal. It is the tool that we always wanted to have for our own servers, and we would not put our names on something that we had typed into a prompt and never looked at again.

## Who does what

**We decide.** What a resource is called, what happens after a failure, who can read a secret, what is left out: the AI asks, suggests and argues, and we choose. Many of its suggestions were turned down, and some things that it had built were
taken out again. The decisions are written down in
[CLAUDE.md](https://github.com/caravel-io/caravel/blob/main/CLAUDE.md), with their dates. That file also lists what the AI chose by itself and we have not confirmed yet.

**The AI writes.** It writes the code, the tests and the first version of the documentation, and looks for mistakes in all of them. The commits carry our name and not that of the AI, as we are the ones who answer for them.

**We try it.** We follow the tutorials, use the program, and send back what is confusing or wrong.

## How it is checked

An AI makes mistakes, and sounds just as sure when it does. So nothing counts as working because the AI says so:

- The tests run the real program. The system tests do so in containers of Debian and Rocky Linux, where they install packages, start services and break things on purpose.
- Every example of a manifest in this book is checked by the tests. The reference is generated from the code.
- Before a release, the tutorials are run from beginning to end, and what they print is compared with what the pages show.
- Each release is signed by hand, with a key that the AI does not have.

What this does not replace: Caravel is young, few people have used it, and nobody outside the project has reviewed its security. It runs as root. Try it on a machine that you can lose first, and use `--check` before you let it change one that you cannot.

## If you find something

If a page is wrong, or reads as if nobody had meant it, [tell us](https://github.com/caravel-io/caravel/issues). That is a bug like any other.
