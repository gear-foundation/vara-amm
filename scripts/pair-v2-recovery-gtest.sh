#!/bin/bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
: "${RIVR_TEST_VFT_WASM:?Set RIVR_TEST_VFT_WASM to the absolute path to the legacy VFT fixture}"
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
rsync -a --exclude target "$root/contracts/" "$work/contracts/"

# Only the disposable WASM exposes synthetic observations. It uses ordinary VFT
# transfers to establish the ledger and exercises the unchanged RecoverPaused path.
python3 - "$work/contracts/pair" <<'PY'
from pathlib import Path
import sys

pair = Path(sys.argv[1])
fixtures = pair / "tests/fixtures/recovery-probe"
program = pair / "app/src/lib.rs"
source = program.read_text()
anchor = "impl PairProgram {"
assert source.count(anchor) == 1
program.write_text(
    source.replace(anchor, anchor + '''
    pub fn test_probe(&self) -> recovery_probe::RecoveryProbe<'_> {
        recovery_probe::RecoveryProbe::new(PairService::new(
            &self.pair_state, &self.tracker, &self.lp, &self.admins,
        ))
    }
''') + "\nmod recovery_probe;\n"
)
service = (fixtures / "service.rs").read_text()
(pair / "app/src/recovery_probe.rs").write_text(service)
state = pair / "app/src/services/pair/funcs.rs"
state.write_text(state.read_text() + "\n" + (fixtures / "state.rs").read_text())
module = pair / "tests/mod.rs"
module.write_text(module.read_text() + "\nmod recovery_probe;\n")
(pair / "tests/recovery_probe.rs").write_text((fixtures / "scenarios.rs").read_text())
PY

cd "$work/contracts"
CARGO_TARGET_DIR="${RIVR_RECOVERY_TARGET_DIR:-"$work/target"}" \
  cargo test --locked --release -p pair --test mod -- recovery_probe::
