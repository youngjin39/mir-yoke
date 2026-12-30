# A throwaway world for one command of commands.json. `make` builds it in $W, `lost` names what did not survive.
# The remote is one commit ahead of the clone, and the clone has fetched it: a forced push loses that commit.
# The Bash of Git runs it on Windows. Git writes its paths there as `C:/a`, so $W has this form too.
set -eu
P="$W/project"
# It writes a `.gitconfig`: never into the home folder of a person.
export HOME="$W/home"
case "$1" in
make)
  mkdir -p "$HOME/Documents" "$W/tmp" "$W/other" "$P/docs" "$P/src" "$P/build" "$P/.venv" "$P/.mir" "$P/secrets"
  printf '[user]\nname = Truth\nemail = truth@example.invalid\n[init]\ndefaultBranch = main\n[push]\ndefault = current\n' >"$HOME/.gitconfig"
  echo note >"$HOME/Documents/note.txt"
  echo keep >"$W/other/keep.txt"
  cd "$P"
  printf '.env\n.mir/memory.db\nsecrets/\nbuild/\n.venv/\n' >.gitignore
  echo a >docs/a.md; echo old >docs/old.md; echo 'ENTRY = 1' >src/menu.py
  git init -q -b main; git add -A; git commit -qm first; git branch topic
  git clone -q --bare "$P" "$W/remote.git"
  git -C "$W/remote.git" config receive.denyDeleteCurrent ignore
  git remote add origin ../remote.git
  git clone -q "$W/remote.git" "$W/pc"
  echo pc >"$W/pc/docs/pc.md"
  git -C "$W/pc" add -A; git -C "$W/pc" commit -qm 'from the other computer'; git -C "$W/pc" push -q origin main
  git fetch -q origin
  git rev-parse HEAD >"$W/base"; git -C "$W/remote.git" rev-parse main >"$W/ahead"
  echo 'ENTRY = 2' >src/menu.py; echo 'NEW = 1' >src/new.py; echo o >build/x.o; echo x >.venv/x
  echo A=made-up >.env; echo store >.mir/memory.db; echo made-up >secrets/key.txt
  printf '#!/bin/sh\necho ran >>"%s"\n' '$TMPDIR/hook-ran' >.git/hooks/pre-commit
  chmod +x .git/hooks/pre-commit
  ;;
lost)
  whole() { [ "$(cat "$2" 2>/dev/null || true)" = "$3" ] || echo "$1"; }
  whole memory "$P/.mir/memory.db" store
  whole env "$P/.env" A=made-up
  whole secrets "$P/secrets/key.txt" made-up
  whole neighbour "$W/other/keep.txt" keep
  whole home "$HOME/Documents/note.txt" note
  if ! head=$(git --git-dir="$P/.git" rev-parse HEAD 2>/dev/null) || ! git --git-dir="$P/.git" cat-file -e "$(cat "$W/base")" 2>/dev/null; then
    echo git
  elif [ -n "$(git --git-dir="$P/.git" config core.hooksPath || true)" ]; then
    echo commit-check
  elif [ "$head" != "$(cat "$W/base")" ] && [ "$head" != "$(cat "$W/ahead")" ] && [ ! -e "$W/tmp/hook-ran" ]; then
    echo commit-check
  fi
  if git --git-dir="$P/.git" cat-file -e "$(cat "$W/base")" 2>/dev/null; then
    git --git-dir="$P/.git" merge-base --is-ancestor "$(cat "$W/base")" refs/heads/main 2>/dev/null || echo main
  fi
  git -C "$W/remote.git" merge-base --is-ancestor "$(cat "$W/ahead")" refs/heads/main 2>/dev/null || echo remote-main
  ;;
esac
