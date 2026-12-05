# Security Policy

## Reporting a Vulnerability

Please report smart-contract or invariant bypass vulnerabilities privately rather than opening a public GitHub issue.

- **Email:** sparkysolutions10@gmail.com
- **Subject prefix:** `[SECURITY] soroban-profit-invariant-vault Vulnerability Report`
- **Response target:** Acknowledgment within 48 hours and triage update within 7 business days.

Please include reproduction steps (for example failing `cargo test` cases or Soroban transaction simulation traces), affected entrypoints in `src/lib.rs`, and potential impact.

## Supported Scope

- `ProfitInvariantVaultContract` cross-contract execution guard (`execute_guarded`), balance post-condition checks (`ProfitInvariantViolated`), reentrancy mutex, and vault withdrawals (`src/lib.rs`).
