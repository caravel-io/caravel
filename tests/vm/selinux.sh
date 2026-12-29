#!/usr/bin/env bash
# Test everything about SELinux in a virtual machine, as containers cannot enforce it, and Mount with real disks.
#
#   tests/vm/selinux.sh            Rocky Linux 8, 9 and 10
#   tests/vm/selinux.sh 10         only that version
#   tests/vm/selinux.sh --shell 9  the same, and leave the machine running to look around in it
#
# Needs qemu-system-aarch64 or qemu-system-x86_64, qemu-img, the UEFI firmware for ARM
# (qemu-efi-aarch64 on Debian), python3, curl, ssh, and Docker to build the binary. As root in Debian:
#   apt-get install qemu-system-arm qemu-efi-aarch64 qemu-utils
#
# It downloads the cloud image of Rocky Linux, checks it, and works on a copy of it. The machine
# takes 2 GB of memory. Without /dev/kvm everything is emulated, and one version takes half an
# hour or more. The image of version 8 has 2 GB, the others 0.5 GB.
#   VM_DIR=<dir>           where to keep the images; default ~/.cache/caravel-vm. A run adds up to 1 GB
#   CARAVEL_BIN_DIR=<dir>  test the `caravel` in that directory, which must run on glibc 2.28.
#                          A `caravel-server` in it is tested too
#   MODULE_DIR=<dir>       a module in Rust called `web`, built with `caravel module build` from
#                          tests/rust_module, to run it as well
# Behind a proxy: set the usual *_PROXY variables, and EXTRA_CA_FILE if it inspects TLS.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
keep=no
[ "${1:-}" != --shell ] || { keep=yes; shift; }
[ $# -gt 0 ] || set -- 8 9 10
images=${VM_DIR:-$HOME/.cache/caravel-vm}
mkdir -p "$images"
work=$(mktemp -d "$images/run.XXXXXX")
vm=""
fail() { echo "FAIL: $*" >&2; exit 1; }
stop() {
  if [ -n "$vm" ]; then
    kill "$vm" 2>/dev/null || true
    wait "$vm" 2>/dev/null || true
  fi
  vm=""
}
cleanup() {
  stop
  rm -rf "$work"
}
trap cleanup EXIT

arch=$(uname -m)
[ "$arch" != arm64 ] || arch=aarch64
qemu=(qemu-system-"$arch" -smp 4 -m 2048 -display none -monitor none)
if [ -w /dev/kvm ]; then
  qemu+=(-accel kvm -cpu host)
elif [ "$arch" = aarch64 ]; then
  qemu+=(-accel tcg,thread=multi -cpu neoverse-n1)
else
  qemu+=(-accel tcg,thread=multi -cpu max)
fi
machine=(-M q35)
if [ "$arch" = aarch64 ]; then
  firmware=/usr/share/AAVMF
  [ -e $firmware/AAVMF_CODE.fd ] || fail "there is no $firmware/AAVMF_CODE.fd; install qemu-efi-aarch64"
fi
# firmware VERSION: set `machine`, with the firmware that starts this version, and nothing remembered.
firmware() {
  [ "$arch" = aarch64 ] || return 0
  local code=$firmware/AAVMF_CODE.fd vars=$firmware/AAVMF_VARS.fd
  if [ "$1" = 8 ]; then
    # Its kernel crashes the firmware of Debian 13, but not the one of Rocky Linux 9.
    code=$images/QEMU_EFI-pflash.raw vars=$images/vars-template-pflash.raw
    if [ ! -e "$vars" ]; then
      docker run --rm --network host -e "https_proxy=$proxy" -e "http_proxy=$proxy" -e "CA=$extra_ca" rockylinux:9 bash -ec '
        [ -z "$CA" ] || { echo "$CA" >/etc/pki/ca-trust/source/anchors/extra.crt; update-ca-trust; }
        dnf -y -q install edk2-aarch64 >&2
        cd /usr/share/edk2/aarch64 && tar chf - QEMU_EFI-pflash.raw vars-template-pflash.raw' >"$work/firmware.tar"
      tar xf "$work/firmware.tar" -C "$images" QEMU_EFI-pflash.raw vars-template-pflash.raw
      rm "$work/firmware.tar"
    fi
  fi
  cp "$vars" "$work/vars.fd"
  machine=(-M virt -drive "if=pflash,format=raw,readonly=on,file=$code"
    -drive "if=pflash,format=raw,file=$work/vars.fd")
}
port() { python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])'; }

bin=${CARAVEL_BIN_DIR:-}
extra_ca=""
[ -z "${EXTRA_CA_FILE:-}" ] || extra_ca=$(cat "$EXTRA_CA_FILE")
proxy=${https_proxy:-${HTTPS_PROXY:-}}
if [ -z "$bin" ]; then
  bin=$work/bin
  args=()
  [ -z "$proxy" ] || args=(--build-arg "http_proxy=$proxy" --build-arg "https_proxy=$proxy")
  docker build -q --network host ${args[@]+"${args[@]}"} --build-arg EXTRA_CA="$extra_ca" \
    -f "$repo/tests/distro/Dockerfile" --target binary -o "type=local,dest=$bin" "$repo"
fi

# cloud-init in the machine reads this from a small disk, to let us in.
ssh-keygen -q -t ed25519 -N '' -f "$work/key"
mkdir "$work/seed"
cat >"$work/seed/user-data" <<SEED
#cloud-config
disable_root: false
users:
  - name: root
    ssh_authorized_keys: ["$(cat "$work/key.pub")"]
SEED
echo "instance-id: caravel-test" >"$work/seed/meta-data"
: >"$work/seed/vendor-data"

for version in "$@"; do
  name=Rocky-$version-GenericCloud-Base.latest.$arch.qcow2
  url=https://dl.rockylinux.org/pub/rocky/$version/images/$arch/$name
  sum=$(curl -sSf "$url.CHECKSUM" | sed -n 's/^SHA256 (.*) = //p')
  [ -n "$sum" ] || fail "no checksum for $name"
  if [ "$(sha256sum "$images/$name" 2>/dev/null | cut -d' ' -f1)" != "$sum" ]; then
    curl -sSf -o "$images/$name" "$url"
    [ "$(sha256sum "$images/$name" | cut -d' ' -f1)" = "$sum" ] || fail "$name has the wrong checksum"
  fi
  rm -f "$work/disk.qcow2"
  qemu-img create -q -f qcow2 -b "$images/$name" -F qcow2 "$work/disk.qcow2"
  ssh_port=$(port)
  firmware "$version"
  "${qemu[@]}" "${machine[@]}" -drive "if=virtio,format=qcow2,file=$work/disk.qcow2,discard=unmap,detect-zeroes=unmap" \
    -netdev "user,id=net,hostfwd=tcp:127.0.0.1:$ssh_port-:22" -device virtio-net-pci,netdev=net,romfile= \
    -device virtio-rng-pci \
    -drive "if=none,id=seed,driver=vvfat,label=cidata,read-only=on,dir=$work/seed" -device virtio-blk-pci,drive=seed \
    -serial "file:$work/console.log" </dev/null &
  vm=$!
  forward=()
  # The machine reaches the proxy as its own port 3128.
  [ -z "$proxy" ] || forward=(-R "3128:$(sed 's|.*://||; s|.*@||; s|/.*||' <<<"$proxy")")
  x() {
    ssh -q -i "$work/key" -p "$ssh_port" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null \
      -o BatchMode=yes -o ConnectTimeout=20 ${forward[@]+"${forward[@]}"} root@127.0.0.1 "$@"
  }
  up() {
    for _ in $(seq 200); do
      kill -0 "$vm" 2>/dev/null || fail "the machine stopped"
      # Not one that is still going down.
      [ "$(x cat /proc/sys/kernel/random/boot_id 2>/dev/null || echo "$1")" != "$1" ] && return
      sleep 3
    done
    tail -n 20 "$work/console.log" >&2
    fail "the machine did not start"
  }
  up ""
  echo "=== $(x 'cat /etc/rocky-release; uname -r; getenforce; rpm -q selinux-policy' | paste -sd ' ')"
  if [ -n "$extra_ca" ]; then
    x 'cat >/etc/pki/ca-trust/source/anchors/extra.crt && update-ca-trust' <<<"$extra_ca"
  fi
  if [ -n "$proxy" ]; then x 'echo proxy=http://127.0.0.1:3128 >>/etc/dnf/dnf.conf'; fi
  x 'cat >/usr/local/bin/caravel && chmod 755 /usr/local/bin/caravel' <"$bin/caravel"
  tar cf - -C "$here" . | x 'mkdir /t && tar xf - -C /t --no-same-owner'
  if [ -e "$bin/caravel-server" ]; then
    tar cf - -C "$repo/packaging/server" . -C "$bin" caravel-server | x 'mkdir /t/server && tar xf - -C /t/server --no-same-owner'
  else
    echo "  without caravel-server, as $bin has none"
  fi
  if [ -n "${MODULE_DIR:-}" ]; then
    tar cf - -C "$MODULE_DIR" --exclude=target . | x 'mkdir /t/module && tar xf - -C /t/module --no-same-owner'
  else
    echo "  without a module in Rust, as MODULE_DIR is not set"
  fi
  x 'dnf -y -q install httpd git tar cronie audit python3 policycoreutils-python-utils' >/dev/null 2>&1 ||
    fail "installing packages"
  x bash /t/story.sh before
  boot=$(x cat /proc/sys/kernel/random/boot_id)
  x systemctl reboot || true
  up "$boot"
  x bash /t/story.sh after
  x bash /t/rules.sh
  x bash /t/places.sh
  x bash /t/labels.sh
  x HOW=service bash /t/labels.sh
  x bash /t/agent.sh
  x bash /t/disks.sh
  if [ $keep = yes ]; then
    cp "$work/key" "$images/key"
    echo "ssh -i $images/key -p $ssh_port root@127.0.0.1    Ctrl+C here stops the machine"
    wait "$vm"
  fi
  stop
done
echo "OK"
