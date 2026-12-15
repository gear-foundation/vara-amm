#!/bin/bash
# Test-only legacy extended-vft fixture. Never deploy this WASM outside gtest.
set -euo pipefail
src="${1:?Pass legacy extended-vft workspace}"
out="${2:?Pass absolute test target directory}"
[[ "$out" = /* ]]
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
rsync -a --exclude target --exclude .git "$src/" "$work/"
python3 - "$work/vft-service/src/lib.rs" <<'PY'
from pathlib import Path
import sys
p = Path(sys.argv[1])
s = p.read_text()
a = s.index('    pub fn transfer_from(')
b = s.index('    #[export]', a)
method = s[a:b].replace('pub fn transfer_from', 'pub async fn transfer_from')
method = method.replace('        let spender =', '''        if self.symbol() == "LateFalse" {
            gstd::exec::sleep_for(30).await;
            return false;
        }
        let spender =''').replace('        mutated\n', '''        if self.symbol() == "LateTrue" {
            gstd::exec::sleep_for(30).await;
        }
        mutated
''')
assert method.count('sleep_for(30)') == 2
p.write_text(s[:a] + method + s[b:])
PY
cd "$work"
CARGO_TARGET_DIR="$out" cargo +1.91.0 build --release --locked -p extended-vft
