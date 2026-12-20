# Script Help and Documentation Convention

Every executable script in `bin/` has built-in help, e.g.:
```bash
./bin/build_docker_image.sh --help
./bin/tag_docker_image.sh --help
./bin/replicate_docker_image.sh -h
```

Exceptions are the sourced helpers `_lib.sh` and `_ecr.sh` (documented in their header; never execute them) and
`set-AWS_REGION.sh`, which must be sourced (`. bin/set-AWS_REGION.sh`) and prints its help only when executed.
Scripts without arguments reject unknown arguments instead of ignoring them.

The Terraform scripts in `terraform/bin/` have their own instructions in `terraform/bin/AGENTS.md`.

All shell scripts must include built-in help documentation using this format:

```bash
#!/usr/bin/env bash
# Usage: script_name.sh [OPTIONS]
#
# One-line description of what the script does.
#
# Longer explanation (2-3 sentences) of functionality, behavior, and any
# prerequisites or dependencies.
#
# OPTIONS:
#   -h, --help     Show this help message
#   [other options]
#
# ENVIRONMENT VARIABLES:
#   VAR_NAME       Description (if applicable)
#
# EXAMPLES:
#   script_name.sh
#   script_name.sh --option value
#
# NOTES:
#   - Important context or warnings
#   - Known limitations
#
# SEE ALSO:
#   README.md  - Project documentation

set -e
if [ -n "${DEBUG}" ]; then
  set -x
fi

SELF_SCRIPT="$(realpath "${BASH_SOURCE[0]}")"
. "$(dirname "${SELF_SCRIPT}")/_lib.sh"
if [[ "${1:-}" == "-h" || "${1:-}" == "--help" ]]; then show_help; exit 0; fi

# ... rest of script
```

**Key points:**
- Lines 2-N: Comment block with `#` prefix (extracted automatically by help function)
- First line: `Usage:` with script name and optional args
- Brief description, then detailed explanation
- Document all options, environment variables, examples
- Use `SEE ALSO:` to cross-reference README.md
- Help function extracts comments until first non-comment line (line with actual code)
- `show_help` and `log_*` helpers come from `bin/_lib.sh` (needs `SELF_SCRIPT`); do not copy the awk snippet. `_lib.sh` also exports `ROOT_DIR`, `BIN_DIR`, `CONFIG_DIR`, `EXE_MERGE`, `EXIT_CODE_*`
- Logging: use `log_debug`/`log_info`/`log_warning`/`log_error` (stderr, level via `LOG_LEVEL`), never `[ $VERBOSE -ge ... ]`
- Handle `-h`/`--help` before any side effects (cd, aws, terraform, `set -x`)
