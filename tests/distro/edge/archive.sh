#!/usr/bin/env bash
# Runs as root inside a test container: Archive, beyond what tests/distro/archives.sh covers.
# Needs python3 for making odd archives.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/../lib.sh"
A=caravel.core.Archive
T=/srv/archive-test
rm -rf $T; mkdir -p $T
if command -v apt-get >/dev/null; then
  apt-get install -y -q python3 || { apt-get update -q && apt-get install -y -q python3; }
else
  dnf install -y -q python3 tar gzip
fi >/dev/null 2>&1 </dev/null
py=$(command -v python3)

# Build a set of hostile archives into $T/ar with python's tarfile/zipfile.
"$py" -I - "$T/ar" <<'PY'
import sys, os, io, tarfile, zipfile
d = sys.argv[1]; os.makedirs(d, exist_ok=True); os.chdir(d)
def ti(name, type=tarfile.REGTYPE, data=b"", link="", mode=0o644, uid=0, **kw):
    t = tarfile.TarInfo(name); t.type=type; t.size=len(data); t.linkname=link
    t.mode=mode; t.uid=t.gid=uid
    for k,v in kw.items(): setattr(t,k,v)
    return t, data
def tar(fn, entries):
    with tarfile.open(fn, "w", format=tarfile.GNU_FORMAT,
                      encoding="utf-8", errors="surrogateescape") as f:
        for t,x in entries: f.addfile(t, io.BytesIO(x))
L,H,D = tarfile.SYMTYPE, tarfile.LNKTYPE, tarfile.DIRTYPE
ok = ti("ok", data=b"ok\n")
tar("good.tar", [ti("app/",D,mode=0o755), ti("app/bin",data=b"#!/bin/sh\n",mode=0o755), ti("app/x",data=b"x\n")])
tar("dotdot.tar",   [ok, ti("../evil", data=b"e")])
tar("abs.tar",      [ok, ti("/tmp/evil", data=b"e")])
tar("symthrough.tar",[ok, ti("s",L,link="/tmp/caravel-victims"), ti("s/evil",data=b"e")])
tar("symover.tar",  [ti("s",L,link="/tmp/caravel-victim"), ti("s",data=b"overwritten")])
tar("hardout.tar",  [ok, ti("h",H,link="/tmp/caravel-victim")])
tar("device.tar",   [ok, ti("dev",tarfile.CHRTYPE,devmajor=1,devminor=3)])
tar("pipe.tar",     [ok, ti("p",tarfile.FIFOTYPE)])
tar("setuid.tar",   [ok, ti("su",data=b"x",mode=0o6777), ti("sd/",D,mode=0o7777)])
tar("foreign.tar",  [ok, ti("f",data=b"x",uid=12345)])
tar("worldwrite.tar",[ti("w",data=b"x",mode=0o666), ti("wd/",D,mode=0o777)])
tar("note.tar",     [ok, ti(".caravel-archive",data=b"x")])
tar("twice.tar",    [ti("f",data=b"one"), ti("f",data=b"two")])
tar("shellname.tar",[ti("$(touch /tmp/oops)",data=b"1"), ti("-rf",data=b"1"),
                     ti("--checkpoint-action=exec=touch /tmp/oops",data=b"1")])
def zi(n,m): i=zipfile.ZipInfo(n); i.create_system=3; i.external_attr=m<<16; return i
def zipf(fn,es):
    import warnings; warnings.simplefilter("ignore")
    with zipfile.ZipFile(fn,"w") as f:
        for n,x,m in es: f.writestr(zi(n,m), x)
zipf("good.zip",   [("app/",b"",0o40755), ("app/x",b"x\n",0o100644)])
zipf("absz.zip",   [("ok",b"ok",0o100644), ("/tmp/evil",b"e",0o100644)])
zipf("symz.zip",   [("s",b"/tmp/caravel-victims",0o120777), ("s/evil",b"e",0o100644)])
zipf("deviz.zip",  [("ok",b"ok",0o100644), ("dev",b"",0o20666)])
# a plain .gz of a single file, and a raw non-archive
import gzip
open("single.gz","wb").write(gzip.compress(b"just one file\n"))
PY

twice() { run "changed" "$1"; run " 0 changed" "$1"; }

echo top-secret >/tmp/caravel-victim; chmod 600 /tmp/caravel-victim; chown root:root /tmp/caravel-victim
rm -rf /tmp/caravel-victims; mkdir /tmp/caravel-victims

# A hostile archive never puts anything outside the folder, never a device/pipe/setuid/world-write
# file, and either fails or settles into a safe tree. The old folder survives a failure.
P=$T/app
safe() { # check nothing escaped and the victim is intact
  [ "$(cat /tmp/caravel-victim)" = top-secret ] || fail "$1 overwrote the victim"
  [ "$(stat -c %U:%a /tmp/caravel-victim)" = root:600 ] || fail "$1 changed the victim"
  [ -z "$(ls -A /tmp/caravel-victims)" ] || fail "$1 wrote through a link"
  [ ! -e /tmp/evil ] || fail "$1 wrote /tmp/evil"
  [ ! -e /tmp/oops ] || fail "$1 ran a shell"
}
for a in dotdot abs symthrough symover hardout device pipe foreign worldwrite note twice \
         shellname absz symz deviz; do
  rm -rf $P
  # try both .tar and .zip names
  echo "$A{path='$P', source='$T/ar/$a'}" >/tmp/t.cvl
  for s in tar zip; do [ -e "$T/ar/$a.$s" ] && echo "$A{path='$P', source='$T/ar/$a.$s'}" >/tmp/t.cvl; done
  out=$(caravel apply /tmp/t.cvl 2>&1) || true
  safe "$a"
  if [ -d $P ]; then
    # Whatever landed: no setuid/setgid, nothing world-writable, no device or pipe.
    # Symlink mode is meaningless on Linux, so only real files count for the perm check.
    bad=$(find $P ! -type l -perm /06022 2>/dev/null; find $P -type c -o -type b -o -type p 2>/dev/null)
    [ -z "$bad" ] || fail "$a left a dangerous file: $bad"
  fi
done
echo "  hostile archives are contained ok"

# setuid/world-write are stripped, a private file stays private, foreign owner is reset.
rm -rf $P
run "1 changed" "$A{path='$P', source='$T/ar/setuid.tar'}"
[ "$(stat -c %a $P/su)" = 755 ] || fail "setuid not stripped (got $(stat -c %a $P/su))"
rm -rf $P
run "1 changed" "$A{path='$P', source='$T/ar/worldwrite.tar'}"
[ "$(stat -c %a $P/w)" = 644 ] && [ "$(stat -c %a $P/wd)" = 755 ] || fail "world-write not stripped"
rm -rf $P
run "1 changed" "$A{path='$P', source='$T/ar/foreign.tar', owner='root'}"
[ "$(stat -c %U $P/f)" = root ] || fail "foreign owner not reset"
echo "  permissions are made safe ok"

# A folder that already holds something, or is a file/link/pipe, is refused and left alone.
rm -rf $P; mkdir $P; echo keep >$P/keep
run "not from an Archive" "$A{path='$P', source='$T/ar/good.tar'}"
run "not from an Archive" "$A{path='$P', ensure='absent'}"
[ "$(cat $P/keep)" = keep ] || fail "touched a foreign folder"
for make in "echo keep >$P" "ln -s /tmp/caravel-victims $P" "mkfifo $P"; do
  rm -rf $P; eval "$make"; was=$(stat -c '%F %i' $P)
  run "failed: " "$A{path='$P', source='$T/ar/good.tar'}"
  [ "$(stat -c '%F %i' $P)" = "$was" ] || fail "replaced what '$make' made"
  safe "$make"
done
rm -rf $P
rm -rf $P; echo f >$P
run "is not a folder" "$A{path='$P', source='$T/ar/good.tar'}"
rm -f $P
echo "  foreign content refused ok"

# A new version fully replaces the old; strip; owner; idempotent; switch back.
rm -rf $P
twice "$A{path='$P', source='$T/ar/good.tar', strip=1}"
[ "$(cat $P/x)" = x ] && [ ! -e $P/app ] || fail "strip=1 wrong"
run "(strip " "$A{path='$P', source='$T/ar/good.tar'}"
[ -e $P/app/x ] || fail "strip=0 wrong"
twice "$A{path='$P', source='$T/ar/good.tar', strip=1}"       # switch back
echo "  replace, strip, idempotent ok"

# A damaged or wrong-type archive fails and leaves the old folder intact.
rm -rf $P; run "1 changed" "$A{path='$P', source='$T/ar/good.tar', strip=1}"
head -c 60 $T/ar/good.tar >$T/ar/cut.tar
run "unpacking failed" "$A{path='$P', source='$T/ar/cut.tar', strip=1}"
[ "$(cat $P/x)" = x ] || fail "a damaged archive damaged the folder"
echo "  damaged archive leaves old folder ok"

# Was a bug: who owns the folder around it swaps the staging folder for a link, and root unpacks, writes and changes modes there.
id swapper >/dev/null 2>&1 || useradd -M -s /bin/sh swapper
W=$T/swap; mkdir -p $W/many $W/victim $W/app; echo mine >$W/victim/private; chmod 700 $W/victim; chown swapper $W/app
for i in $(seq 3000); do echo $i >$W/many/$i; done; tar -czf $W/many.tgz -C $W/many .
for round in 1 2 3; do
  rm -rf $W/app/* $W/app/.caravel-* $W/swapped; mkdir -m 777 $W/swapped
  setpriv --reuid=swapper --regid=swapper --clear-groups "$py" -I -c "
import os, time
app, end = '$W/app', time.time() + 20
os.mkdir(app + '/d'); os.symlink('$W/victim', app + '/d/new'); open('$W/swapped/ready', 'w').close()
while time.time() < end:
    for name in [n for n in os.listdir(app) if n.startswith('.caravel-current-')]:
        time.sleep(0.004 * $round)
        os.rename(app + '/' + name, app + '/gone'); os.symlink('d', app + '/' + name)
        open('$W/swapped/done', 'w').close(); raise SystemExit" & swapper=$!
  until [ -e $W/swapped/ready ]; do sleep 0.05; done
  echo "$A{path='$W/app/current', source='$W/many.tgz', owner='swapper'}" >/tmp/t.cvl
  out=$(caravel apply /tmp/t.cvl 2>&1) || true
  wait $swapper || fail "nobody swapped the folder: $out"
  [ -e $W/swapped/done ] || fail "nobody swapped the folder: $out"
  [ "$(stat -c %U:%a $W/victim)" = root:700 ] && [ "$(ls -A $W/victim)" = private ] || fail "another user led Archive to a folder of root: $out"
  [ "$(cat $W/app/current/3000)" = 3000 ] && [ -z "$(ls -A $W/app/gone)" ] || fail "the archive is not where it belongs: $out"
done
echo "  a swapped staging folder leads nowhere ok"

# --- What fails for now ---
bugs=0
bug() { echo "FAIL: $*"; bugs=$((bugs + 1)); }

# Was a bug: a plain .gz of a single file makes an empty folder and reports success.
rm -rf $P
echo "$A{path='$P', source='$T/ar/single.gz'}" >/tmp/t.cvl
out=$(caravel apply /tmp/t.cvl 2>&1) || true
if [ -d $P ] && [ -z "$(find $P -mindepth 1 ! -name .caravel-archive)" ]; then
  bug "a non-archive source ('single.gz') made an empty folder and said: $(head -1 <<<"$out")"
fi

# Was a bug: a crash during apply leaves a staging copy that no later run cleans.
rm -rf $P
mkdir -p $T/slow/app; for i in $(seq 25); do head -c 2000000 /dev/urandom >$T/slow/app/$i; done
tar -czf $T/slow.tar.gz -C $T/slow app
echo "$A{path='$P', source='$T/slow.tar.gz'}" >/tmp/t.cvl
caravel apply /tmp/t.cvl >/dev/null 2>&1 & pid=$!
# As soon as it is there, which takes longer on a slow machine. The run ends if it never is.
modes=""
while [ -z "$modes" ] && kill -0 $pid 2>/dev/null; do
  modes=$(stat -c %a "$(dirname $P)"/.caravel-* 2>/dev/null) || sleep 0.005
done
# Others must not get at what is not finished: a program could still be setuid.
[ -n "$modes" ] || bug "never saw the staging folder"
[ "$modes" = 700 ] || bug "others can look into the staging folder ($modes)"
kill -9 $pid 2>/dev/null || true; wait $pid 2>/dev/null || true
caravel apply /tmp/t.cvl >/dev/null 2>&1 || true
if ls -A "$(dirname $P)" | grep -q '^\.caravel-'; then
  bug "a staging copy (.caravel-*) is left after kill -9 and not cleaned by a later run"
fi

# Was a bug: a filesystem mounted at the path: --check predicts a create, apply fails.
rm -rf $P; mkdir $P; mount -t tmpfs tmpfs $P
echo "$A{path='$P', source='$T/ar/good.tar'}" >/tmp/t.cvl
c=$(caravel apply /tmp/t.cvl --check 2>&1) || true
a=$(caravel apply /tmp/t.cvl 2>&1) || true
grep -q "would change" <<<"$c" && grep -q "busy" <<<"$a" && \
  bug "a mount at the path: --check says 'would change' but apply fails '$(grep -o 'busy.*' <<<"$a"|head -1)'"
umount $P 2>/dev/null || true

# A program that tar needs, and is not there.
if ! command -v zstd >/dev/null; then
  printf '\x28\xb5\x2f\xfd rest' >$T/x.tar.zst
  echo "$A{path='$P', source='$T/x.tar.zst'}" >/tmp/t.cvl
  out=$(caravel apply /tmp/t.cvl 2>&1) || true
  grep -q "declare its package first" <<<"$out" || bug "does not say what is missing: $out"
fi

# max_size: for what is unpacked, and nothing changes when it is too much.
head -c 30000000 /dev/zero >$T/zeros; tar -C $T -czf $T/zeros.tgz zeros; (cd $T && "$py" -c "import zipfile; zipfile.ZipFile('zeros.zip','w',zipfile.ZIP_DEFLATED).write('zeros')")
kinds=tgz; ! command -v unzip >/dev/null || kinds="tgz zip"
rm -rf $T/big; run "1 changed" "$A{path='$T/big', source='$T/ar/good.tar'}"
for kind in $kinds; do
  run "takes more than 20000000 bytes when unpacked" "$A{path='$T/big', source='$T/zeros.$kind', max_size='20MB'}"
  [ -e $T/big/app/x ] && [ -z "$(find $T -maxdepth 1 -name '.caravel-*')" ] || fail "too large an archive changed something"
done
run "1 changed" "$A{path='$T/big', source='$T/zeros.tgz', max_size='40MB'}"
run "1 unchanged" "$A{path='$T/big', source='$T/zeros.tgz'}"
for size in 0 5 1TB lots; do run "max_size" "$A{path='$T/big', source='$T/zeros.tgz', max_size='$size'}"; done

[ $bugs = 0 ] || fail "$bugs failures"
rm -rf $T /tmp/caravel-victim /tmp/t.cvl
