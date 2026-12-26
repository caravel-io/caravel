#!/usr/bin/env bash
# Runs as root inside a test container: Group and User.
set -euo pipefail
umask 022
fail() { echo "FAIL: $*" >&2; exit 1; }
run() {
  local want=$1 out
  echo "$2" >/tmp/t.cvl
  out=$(caravel apply /tmp/t.cvl ${3:-} 2>&1) || true
  grep -qF -- "$want" <<<"$out" || { echo "$out"; fail "expected '$want' from: $2"; }
}
G=caravel.core.Group U=caravel.core.User

run "2 would change" "$G{name='ops'} $U{name='ann', groups={'ops'}}" --check
getent group ops && fail "check mode made a group"
C="$G{name='ops', gid=4321}
$G{name='extra'}
local ann = $U{name='ann', uid=4322, comment='Ann Example', shell='/bin/bash', groups={'ops'}}
assert(ann.uid == 4322 and ann.group == 'ann' and ann.groups[1] == 'ops' and ann.home == '/home/ann')"
run "3 changed" "$C"
run "3 unchanged, 0 changed" "$C"
[ "$(getent passwd ann | cut -d: -f3,5-7)" = "4322:Ann Example:/home/ann:/bin/bash" ] || fail "wrong user"
[ "$(stat -c %U /home/ann)" = ann ] || fail "no home directory"
passwd -S ann | grep -Eq '^ann (L|LK) ' || fail "a new user can log in with a password"
echo "  creating ok"

run "gid 4321 already belongs to" "$G{name='extra', gid=4321}"
run "uid 4322 already belongs to" "$U{name='bob', uid=4322}"
run "group \"nope\" does not exist" "$U{name='bob', groups={'nope'}}"
run "shell /bin/nope does not exist" "$U{name='bob', shell='/bin/nope'}"
getent passwd bob && fail "made bob"

# Groups are only added, unless told otherwise.
run "1 changed" "$U{name='ann', groups={'extra'}}"
[ "$(id -nG ann)" = "ann extra ops" ] || [ "$(id -nG ann)" = "ann ops extra" ] || fail "wrong groups: $(id -nG ann)"
run "0 changed" "$U{name='ann', groups={'ops', 'ann'}}"
run "1 changed" "$U{name='ann', groups={'extra'}, exact_groups=true}"
[ "$(id -nG ann)" = "ann extra" ] || fail "kept a group: $(id -nG ann)"
run "0 changed" "$U{name='ann', groups={'extra'}, exact_groups=true}"
run "1 changed" "$U{name='ann', groups={}, exact_groups=true}"
[ "$(id -nG ann)" = ann ] || fail "kept groups: $(id -nG ann)"
echo "  groups ok"

run "1 changed" "$U{name='ann', comment='', home='/srv/ann', shell='/bin/sh', group='ops', uid=4400}"
[ "$(getent passwd ann | cut -d: -f3-7)" = "4400:4321::/srv/ann:/bin/sh" ] || fail "wrong changes"
run "0 changed" "$U{name='ann', comment='', home='/srv/ann', shell='/bin/sh', group='ops', uid=4400}"
run "1 changed" "$U{name='ann', home='/home/ann', group='ann'}"
run "1 changed" "$G{name='extra', gid=4500}"
[ "$(getent group extra | cut -d: -f3)" = 4500 ] || fail "wrong gid"
echo "  changing ok"

# A service user, whose group is declared first.
run "2 changed" "$G{name='svc', system=true} $U{name='svc', system=true, home='/var/lib/svc'}"
[ "$(id -gn svc)" = svc ] || fail "did not use the group of the same name"
[ "$(id -u svc)" -lt 1000 ] && [ "$(id -g svc)" -lt 1000 ] || fail "not system IDs"
[ ! -e /var/lib/svc ] || fail "made a home for a system user"
echo "  system users ok"

run "1 changed" "$U{name='svc', ensure='absent', remove_home=true}"
run "1 changed" "$U{name='ann', ensure='absent'}"
run "0 changed" "$U{name='ann', ensure='absent'}"
[ -d /home/ann ] || fail "deleted a home without being asked"
run "2 changed" "$U{name='eve'} $G{name='extra', ensure='absent'}"
run "1 changed" "$U{name='eve', ensure='absent', remove_home=true}"
[ ! -e /home/eve ] || fail "kept the home"
getent group extra && fail "kept a group"
echo "  removing ok"
