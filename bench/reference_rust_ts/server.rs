// Reference idiomatic Rust backend for the same billing full-stack task
// (Requires manual DTO redaction, manual SQL queries, manual overflow & auth checks,
// manual HTTP routing, and runtime tests for balance conservation.)
use std::collections::HashMap;

pub struct AccountRow {
    pub id: u64,
    pub owner: u64,
    pub balance: u64,
    pub ssn_last4: String, // Must be manually stripped before logging or HTTP response!
}

pub struct PendingPayment {
    pub from: u64,
    pub to: u64,
    pub amount: u64,
}

pub enum PaymentResult {
    Settled { receipt: u64 },
    Rejected { reason: &'static str },
}

pub struct BalanceDto {
    pub account_id: u64,
    pub balance: u64,
}

pub struct LedgerService {
    pub accounts: HashMap<u64, AccountRow>,
    pub audit_seq: u64,
}

impl LedgerService {
    pub fn settle(
        &mut self,
        payment: PendingPayment,
        actor_id: u64,
        now_ts: u64,
    ) -> Result<PaymentResult, &'static str> {
        if payment.amount == 0 {
            return Err("amount must be positive");
        }
        if payment.from == payment.to {
            return Err("cannot transfer to same account");
        }
        let src = self.accounts.get(&payment.from).ok_or("source not found")?;
        if src.owner != actor_id {
            return Err("unauthorized actor");
        }
        if src.balance < payment.amount {
            return Ok(PaymentResult::Rejected {
                reason: "insufficient_funds",
            });
        }
        let dst = self.accounts.get(&payment.to).ok_or("dest not found")?;
        if dst.balance.checked_add(payment.amount).is_none() {
            return Ok(PaymentResult::Rejected {
                reason: "balance_overflow_guard",
            });
        }
        // Perform mutations (must manually review to ensure conservation invariant holds!)
        self.accounts.get_mut(&payment.from).unwrap().balance -= payment.amount;
        self.accounts.get_mut(&payment.to).unwrap().balance += payment.amount;
        self.audit_seq += 1;
        let _audit_entry = (payment.from, payment.to, payment.amount, now_ts);
        Ok(PaymentResult::Settled {
            receipt: self.audit_seq,
        })
    }

    pub fn get_balance_dto(&self, account_id: u64) -> Option<BalanceDto> {
        self.accounts.get(&account_id).map(|a| BalanceDto {
            account_id: a.id,
            balance: a.balance,
        })
    }
}

// Plus HTTP JSON route handler glue & SQLite transaction boilerplate (~40 lines in real axum/sqlx)
pub fn handle_http_balance(svc: &LedgerService, raw_id: &str) -> String {
    let id: u64 = raw_id.parse().unwrap_or(0);
    match svc.get_balance_dto(id) {
        Some(dto) => format!("{{\"account_id\":{},\"balance\":{}}}", dto.account_id, dto.balance),
        None => "{\"error\":\"not found\"}".to_string(),
    }
}
