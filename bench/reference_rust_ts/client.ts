// Reference TypeScript client bridge for the Rust backend
export interface BalanceDto {
  account_id: number;
  balance: number;
}

export async function renderBalance(baseUrl: string, acctId: number): Promise<number> {
  const res = await fetch(`${baseUrl}/api/accounts/${acctId}/balance`);
  if (!res.ok) {
    throw new Error(`HTTP ${res.status}`);
  }
  const dto = (await res.json()) as BalanceDto;
  return dto.balance;
}

export async function projectedBalance(
  baseUrl: string,
  acctId: number,
  bonus: number,
): Promise<number> {
  const cur = await renderBalance(baseUrl, acctId);
  return cur + bonus;
}
