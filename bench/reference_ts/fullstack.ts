// Reference idiomatic TypeScript full-stack server (Express/Hono + SQLite style)
export interface AccountRow {
  id: number;
  owner: number;
  balance: bigint;
  ssnLast4: string; // No compile-time secret label; easy to leak into logs/JSON!
}

export interface PendingPayment {
  from: number;
  to: number;
  amount: bigint;
  settled?: boolean; // Runtime flag only; compiler cannot prevent double-spend!
}

export type PaymentResult =
  | { kind: "Settled"; receipt: number }
  | { kind: "Rejected"; reason: string };

export class BillingServer {
  private accounts = new Map<number, AccountRow>();
  private auditLog: Array<{ from: number; to: number; amount: bigint; ts: number }> = [];

  settle(payment: PendingPayment, actorId: number): PaymentResult {
    if (payment.settled) {
      throw new Error("payment already settled");
    }
    if (payment.amount <= 0n || payment.from === payment.to) {
      throw new Error("invalid transfer parameters");
    }
    const src = this.accounts.get(payment.from);
    const dst = this.accounts.get(payment.to);
    if (!src || !dst) throw new Error("account not found");
    if (src.owner !== actorId) throw new Error("unauthorized");
    if (src.balance < payment.amount) {
      return { kind: "Rejected", reason: "insufficient_funds" };
    }
    const MAX_U64 = 18446744073709551615n;
    if (dst.balance > MAX_U64 - payment.amount) {
      return { kind: "Rejected", reason: "balance_overflow_guard" };
    }
    src.balance -= payment.amount;
    dst.balance += payment.amount;
    payment.settled = true;
    const ts = Date.now(); // Hidden nondeterministic global clock!
    this.auditLog.push({ from: payment.from, to: payment.to, amount: payment.amount, ts });
    return { kind: "Settled", receipt: this.auditLog.length };
  }

  // Must remember NOT to return `account` directly because it includes `ssnLast4`!
  getBalanceEndpoint(accountId: number): { balance: string } {
    const acc = this.accounts.get(accountId);
    if (!acc) throw new Error("not found");
    return { balance: acc.balance.toString() };
  }
}

export async function renderBalanceClient(baseUrl: string, acctId: number): Promise<bigint> {
  const res = await fetch(`${baseUrl}/api/accounts/${acctId}/balance`);
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  const data = (await res.json()) as { balance: string };
  return BigInt(data.balance);
}

export async function projectedBalanceClient(
  baseUrl: string,
  acctId: number,
  bonus: bigint,
): Promise<bigint> {
  const cur = await renderBalanceClient(baseUrl, acctId);
  return cur + bonus;
}
