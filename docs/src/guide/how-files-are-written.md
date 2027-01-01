# Writing files safely as root

**Learn:** [Your first manifest](first-manifest.md) · **Use:** [Files](resources.md#files) · **Look up:** [`File`](../reference/file.md)

Writing a file is one line in most languages. This page is about why it takes Caravel a few hundred, and what you can rely on because of that. It assumes that you know what an inode and a file descriptor are.

Two things can go wrong with the one line, `std::fs::write(path, content)`:

- **Somebody reads the file while it is being written.** They see the first half of it, or nothing. So does everybody if the power fails at this moment.
- **Somebody else decides where the path leads.** Caravel runs as root. If a user can change a part of the path, root writes wherever that user likes.

## Never half a file

A file is never changed in place. Caravel writes a new one beside it, and then gives the new one the name of the old. The kernel does the last step, `rename`, as a whole: each program sees either all of the old file or all of the
new one.

This is what `strace` shows for a file that exists, shortened:

```text
openat("/proc/self/fd/7/./.caravel-5faab372d8fe-WpKmkh", O_RDWR|O_CREAT|O_EXCL, 0600) = 6
write(6, "Ahoy\n", 5)
fchown(6, 0, 0)
fchmod(6, 0644)
fsync(6)
renameat("/proc/self/fd/7/./.caravel-5faab372d8fe-WpKmkh", "/proc/self/fd/7/motd")
```

The order matters:

1. The new file begins with mode `0600`, so nobody else can read it before its owner and mode are right. Otherwise a private key would be readable for a moment.
2. The owner comes before the mode, as a change of the owner clears the setuid bit.
3. `fsync` puts the content on the disk before the rename. Without it, a power cut could leave the new name with an empty file.
4. If the resource has a `validate`, it runs on the new file now. If `visudo` or `nginx -t` refuses it, the file is thrown away, and the old one was never touched.
5. The old version goes to the [history](history.md), just before the rename.

What you did not declare is carried over from the old file: owner, group, mode, ACLs and SELinux labels. There is one exception. If the file gets a **new owner**, the write permission of the group and others, the ACLs and
setuid go, as the old owner chose those. They could have let themselves in through them.

## Where does the path lead?

Say your manifest has this, and `anne` is an ordinary user:

```lua
caravel.core.File{
  path    = "/home/anne/app/passwd",
  content = "...",
}
```

`anne` owns her home folder. She can delete the folder `app` there, and put a link in its place:

```sh
ln -s /etc /home/anne/app
```

A program that runs as root and simply opens the path now writes to `/etc/passwd`. To look first, and write after that, does not help: `anne` can swap the folder between the two. This is called a race, and a program that
tries it in a loop wins it sooner or later.

So Caravel does not hand the path to the kernel in one piece. It walks there itself, one folder at a time, and **holds each folder open**:

```text
openat("/",                    O_PATH|O_DIRECTORY|O_NOFOLLOW) = 6
openat("/proc/self/fd/6/opt",  O_PATH|O_DIRECTORY|O_NOFOLLOW) = 7
openat("/proc/self/fd/7/motd", O_RDONLY|O_NOFOLLOW)
```

`O_NOFOLLOW` makes the kernel refuse a link. The descriptor 7 stands for the folder itself and not for its name. Whoever renames or swaps `/opt` after that only changes what the name leads to, and root goes on
working in the folder that it checked. This is why all paths in the output of `strace` begin with `/proc/self/fd`.

## Links that are fine

To refuse every link would be simple, and wrong: `/var/run` and `/bin` are links on most systems. So at each link, Caravel asks who could have made it:

```rust
// devkit/src/place.rs
fn trusted_link(dir: &Metadata, link: &Metadata) -> bool {
    let anyone_can_move_files = dir.mode() & 0o1002 == 0o002;
    trusted(link.uid()) && trusted(dir.uid()) && !anyone_can_move_files
}
```

It is followed if the link and its folder both belong to root, or to the user who runs Caravel, and if not everybody can move files in that folder. `0o1002` are two bits: everybody may write, and the sticky bit, which
`/tmp` has so that users cannot rename the files of others.

Any other link is an error, and the run stops:

```text
failed: File /home/anne/app/passwd at -e:1: /home/anne/app is a symlink that another user could have made, so it is not followed; declare the path it leads to instead
```

A link at the end of the path is never followed, whoever made it. Use `ensure = "link"` to manage the link, or declare the file that it leads to.

## Who uses this

Everything that Caravel writes to a path that you declare goes through these two pieces, `Place` for the way there and `Replacement` for the new file. `Cron`, `Timer`, `Sysctl`, `AuthorizedKey` and others are made of `File`. Modules in
Rust get the same as `File::at(...)` from `caravel-devkit`, so you do not have to think about any of this in your own. Programs that Caravel starts, such as `git` or `tar`, know nothing of it. What they make is put together
in a folder that only root can enter, or they run as the `owner` that you declared.

## Why it is like this

**Why not write in place if the file is small?** Small files are torn apart less often, but not never. And a second way to write would be a second way to get it wrong.

**Why not the system call `openat2`?** It can refuse links in a whole path at once. But it refuses either all links or none, so `/var/run` would not work. It also needs Linux 5.6, and Caravel supports systems with an older kernel.

**What is weak about it?**

- A new file means a new inode. Hard links to the old file keep the old content. A file that is a mount point of its own, as Docker does with `/etc/hosts`, cannot be replaced, and Caravel says so. A program that holds the old
  file open, such as `tail -f`, does not notice the new one.
- The folder needs room for both versions for a moment.
- Holding folders open takes `/proc`, which Linux has. On macOS, the walk is the same, but somebody who swaps a folder at the right moment is not stopped.
- Files are safe one by one, and not as a group. If two belong together, there is a moment with one of them new and the other old. Reload the service after both, with [`on_change`](reacting.md).

## Where to look in the code

| File | What is there |
|---|---|
| `devkit/src/place.rs` | The walk, and `trusted_link`. Its tests swap folders while it works |
| `devkit/src/file.rs` | `Replacement::put`: the new file, step by step |
| `src/resource/file.rs` | The resource `File`, built on both |
