# Supported systems

Caravel manages these systems, on x86_64 and ARM:

| System | Versions |
|---|---|
| Debian | 12, 13 |
| Ubuntu | 22.04, 24.04, 26.04 |
| RHEL and rebuilds | 8, 9, 10. Tested on Rocky Linux |

They need systemd. Containers work too, but Caravel is made for servers that are kept for years.

On a Mac, you can write and check your code, but Caravel does not manage Macs. There is no version for Windows. On both, you can practice in a [container](installation.md#in-a-container-for-practice).

Other systems with systemd and apt or dnf may work, but are not tested. The only library that the program uses from the system is the C library, glibc, in version 2.28 or newer. All of the systems above have that.

The [Caravel server](../server/installation.md) runs on the same versions of Linux.
