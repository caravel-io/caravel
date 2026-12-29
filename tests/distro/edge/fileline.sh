#!/usr/bin/env bash
# Runs as root inside a test container: FileLine on files as they are found on servers.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/../lib.sh"
w=/srv/line-test
L="caravel.core.FileLine{path='$w/f',"
rm -rf $w && mkdir -p $w && cd $w
# edit BEFORE AFTER PARAMETERS: both as for printf. --check changes nothing, and a second run neither.
edit() {
  printf "$1" >f && printf "$1" >before && printf "$2" >want
  run "1 would change" "$L $3}" --check
  cmp -s f before || fail "--check changed the file: $3"
  run "1 changed" "$L $3}"
  cmp f want || { cat -A f; fail "wrong result of: $3"; }
  run "1 unchanged" "$L $3}"
}
# refuse WHY CONTENT PARAMETERS: an error, and the file stays.
refuse() {
  printf "$2" >f && printf "$2" >before
  run "$1" "$L $3}"
  grep -q "1 failed" <<<"$out" && cmp -s f before || fail "not refused: $3"
}

# Line endings, no final newline, a BOM, and bytes that are not text.
edit '' 'x\n' "line='x'"
edit 'a' 'a\nx\n' "line='x'"
edit 'a\r\nb' 'a\r\nb\r\nx\r\n' "line='x'"
edit 'a\r\nx=1\r\n' 'a\r\nx=2\r\n' "line='x=2', match='^x='"
edit 'a\nx=1' 'a\nx=2' "line='x=2', match='^x='"
edit '\xef\xbb\xbfa\n\0\xff\n' '\xef\xbb\xbfa\n\0\xff\nx\n' "line='x'"
# All lines that match go, and only those. Without all, different ones are an error.
edit 'a=1\r\nb\r\n#a=2\r\na=1' 'b\r\n' "ensure='absent', match='^#?a=', all=true"
edit 'a\xe9\nb\na\n' 'b\n' "ensure='absent', match='^a', all=true"
refuse "several different lines" 'a=1\nb\n#a=2\n' "ensure='absent', match='^#?a='"
refuse "fits every line" 'a\nb\n' "ensure='absent', match='.*', all=true"
edit 'x\n x\nx \n#x\n' ' x\nx \n#x\n' "ensure='absent', line='x'"
edit 'x=1\nb\nx=1\n' 'x=2\nb\nx=2\n' "line='x=2', match='^x='"
edit 'x' '' "ensure='absent', match='x'"
echo "  line endings ok"

# Where it goes.
edit 'a\nMatch x\nMatch y\n' 'a\nnew\nMatch x\nMatch y\n' "line='new', before='^Match'"
edit 'a\nMatch x\nMatch y' 'a\nMatch x\nMatch y\nnew\n' "line='new', after='^Match'"
edit 'a\n' 'a\nnew\n' "line='new', before='none'"
edit 'a\r\nb\r\n' 'new\r\na\r\nb\r\n' "line='new', before=''"
edit 'x=1\na\n' 'x=2\na\n' "line='x=2', match='^x=', before='^a'"
# One below belongs to something else.
edit 'a\nx=1\n' 'x=2\na\nx=1\n' "line='x=2', match='^x=', before='^a'"
echo "  before and after ok"

# Nothing in a line or a pattern is special to a shell, a replacement or the terminal.
edit 'x=1\n' 'x=$1 ${0} \\1 %%s `id` "q" ; $(touch /srv/line-test/no)\n' \
  "line=[[x=\$1 \${0} \\1 %s \`id\` \"q\" ; \$(touch $w/no)]], match='^(x)=', validate='grep -q touch %s'"
[ ! -e no ] || fail "a shell ran the line"
edit 'a\n' 'a\n\x1b[31m\n' "line='\\27[31m'"
printf 'a\n' >f; run "1 changed" "caravel.core.FileLine{path='$w/f', line='\\27[31m'}" --diff
! grep -q $'\x1b' <<<"$out" || fail "printed a control character"

refuse "several different lines" 'x=1\nx=2\n' "line='x=3', match='^x='"
refuse "several different lines" 'x=1\nx=2\n' "ensure='absent', match='^x='"
refuse "match must also match line" 'x\n' "line='x', match='^#x'"
refuse "must be one line" 'x\n' "line='a\\nb'"
refuse "look-around" 'x\n' "line='x', match='(?!a)x'"
refuse "exceeds size limit" 'x\n' "line='x', match='(x{1000}){1000}'"
refuse "set only one of before and after" 'x\n' "line='y', before='x', after='x'"
refuse "takes either line or match" 'x\n' "ensure='absent', line='x', match='x'"
refuse "validation failed (exit status: 3): no" 'x\n' "line='y', validate='echo no; exit 3; %s'"
[ -z "$(ls -A | grep '^\.')" ] || fail "left a temporary file"
# A path of its own, as the history keeps nothing of it from then on.
printf 'tok=1\ntok=2\n' >secret
run "make it more exact" "caravel.core.FileLine{path='$w/secret', line='tok=hush', match='^tok', sensitive=true}" --verbose --diff --report r.json
! grep -q "hush\|tok=" <<<"$out$(cat r.json)" || fail "shows a sensitive line"
echo "  mistakes ok"

# What else the file has.
echo a >f && chown nobody f && chmod 6750 f && setfacl -m u:daemon:r f
getfacl -p f >acl
run "1 changed" "$L line='b'}"
getfacl -p f | diff acl - || fail "lost an owner, mode or ACL"
rm f && ln -s want f
run "is a symlink" "$L line='b'}"
rm f && mkfifo f
run "is not a file" "$L line='b'}"
rm f
run "does not exist; declare a File first" "$L line='b'}"
run "1 unchanged" "$L line='b', ensure='absent'}"
echo "  permissions and other files ok"

# Many lines of one file, and old versions of it.
echo a >many
many="for i = 1, 200 do caravel.core.FileLine{path='$w/many', line='n' .. i} end"
run "200 changed" "$many"
run "200 unchanged" "$many"
[ "$(wc -l <many)" = 201 ] || fail "lost a line"
caravel history $w/many | tail -1 | grep -q ' 0644 root root  2 ' || fail "did not keep the first version"
seq 1000000 >f
run "1 changed" "$L line='x', match='(x+x+)+y|^x'}"
[ "$(tail -1 f)" = x ] || fail "did not add to a large file"
echo "  many lines ok"

bugs=0
bug() { echo "FAIL: $*" >&2; bugs=$((bugs + 1)); }
try() { echo "$1" >/tmp/t.cvl; shift; out=$(caravel apply /tmp/t.cvl "$@" 2>&1) || true; }

# Was a bug: `.` does not match a byte that is not UTF-8, so the line is not found.
printf 'name=caf\xe9\n' >f
try "$L line='name=x', match='^name=.*\$'}"
[ "$(cat f)" = "name=x" ] || bug "added a second line, beside one in Latin-1"
printf 'name=caf\xe9\n' >f
try "$L ensure='absent', match='^name=.*\$'}"
[ ! -s f ] || bug "did not remove a line in Latin-1, and said that it is unchanged"

# Was a bug: check mode looks at the file without what earlier declarations would do.
printf '#x=1\nx=2\n' >f
two="$L ensure='absent', line='#x=1'} $L line='x=3', match='^#?x='}"
try "$two" --check
grep -q "2 would change" <<<"$out" || bug "--check fails, and apply does not"
try "$two"
[ "$(cat f)" = "x=3" ] || fail "apply failed too"

# Was a bug: the error prints lines of a file that only root can read.
printf 'password=hush\n#password=\n' >f && chmod 600 f
try "$L line='password=x', match='password='}" --report r.json
! grep -q hush <<<"$out$(cat r.json)" || bug "shows lines of a private file"
chmod 644 f

# Was a bug: what someone else writes while `validate` runs is lost.
echo a >f
(sleep 0.5; echo other >>f) &
try "$L line='x', validate='sleep 1; test -s %s'}"
wait
grep -q other f || bug "lost what someone else wrote"

# Was a bug: a declaration that is in its own way.
echo a >f
try "$L line='match foo', match='foo'}"
grep -q "1 changed" <<<"$out" || bug "is already declared, by itself"

# Was a bug: the ACL that the folder gives to new files (also in File).
mkdir acls && echo a >acls/f && chmod 640 acls/f && setfacl -d -m u:daemon:r acls
try "caravel.core.FileLine{path='$w/acls/f', line='x'}"
! getfacl -cp acls/f | grep -q daemon || bug "gave a user the right to read"
cd / && rm -rf $w
[ $bugs = 0 ] || fail "$bugs failures"
