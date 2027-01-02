# Axiom 编程语言设计规范（v0.1 架构草案）

> **历史架构草案说明**　本文档为早期架构设计草案；草案中“彻底消除别名”和“严禁隐式类型转换”的早期表述已由现行实现演进。当前 100% 纯 Axiom 自举编译器与后文本 Agent 语义图载体实现请参见[后文本 Agent 载体](post-text-substrate.md)、[AI 工具与 MCP](ai-tools.md)和[自举架构](../bootstrap/README.md)。

> **核心理念**：*人类写公理（意图、边界、安全策略），AI 写实现，编译器做数学证明与确定性仿真。*  
> **文件后缀**：`.ax`（暂定代号 **Axiom**，可随时更名）  
> **目标定位**：比 Blood 高出 2～3 个数量级的 **AI-Native 全栈与系统编程语言**——编译为原生机器码、Wasm 与 GPU Kernel。

---

## 1. 为什么 Blood 还不够，以及“1000 倍跃迁”从哪来？

Blood（`anomalyco/blood`）迈出了正确的一步：去掉 GC 与显式生命周期、引入 `needs`/`fails` 副作用签名、极速增量编译、内置属性测试。但它依然停留在 **“改进版传统文本语言”** 的范式内，AI 写真实软件时 99% 的损耗并没有被消灭：

| 维度 | Rust | Blood | **Axiom（本设计）** | 数量级跃迁来源 |
| :--- | :--- | :--- | :--- | :--- |
| **代码载体** | 文本文件 | 文本文件 | **内容寻址语义图 + 规范文本双投影** | 零解析错误、零 import/依赖地狱、AI 上下文 Token 缩减 **10×** |
| **内存模型** | 借用检查 + 显式 `'a` | 来源追踪（无 `'a`） | **可变值语义（MVS）+ 一等列式表 `table`** | 彻底消除引用图与别名，AI 零借用报错 + 原生 SIMD/GPU 布局 |
| **验证方式** | 单测 + 手写断言 | 精化类型 + 属性测试 | **三层自动验证阶梯（类型 → SMT 证明 → 确定性仿真）** | 从“靠测试碰运气”升级为“数学证明 + 1 毫秒种子级全量回放” |
| **AI 交互** | 文本报错 + grep 盲猜 | 快速增量编译报错 | **原生 Agent 编译器协议（ACP）+ 类型洞求解 + 最小反例** | 把“试错 10 轮”压到 **1～2 轮收敛（5×～10×）** |
| **安全审计** | 逐行读代码 | 看 `needs` 查副作用 | **`uses` 能力 + `policy` 信息流标签 + `typestate` 状态机** | 人类只审计 5% 的公理契约，即可对 95% AI 实现零信任验收（**10×～20×**） |
| **工程架构** | 多语言胶水拼装 | 自带标准库，边界仍割裂 | **单代码跨端切片（`@client/@server/@gpu`）+ `durable` 持久化** | 消灭前后端 DTO、SQL 迁移、缓存同步等 80% 胶水代码（**5×**） |

> [!IMPORTANT]
> 这 6 个支柱不是功能堆砌，而是**严格互相支撑的闭环**：  
> **无别名值语义** → 消除了指针别名，才让 **SMT 自动证明** 变得高速且无需手写引理；  
> **显式代数效应** → 拦截了一切外部 IO，才让 **100% 确定性仿真回放** 和 **跨端安全切片** 成为可能；  
> **内容寻址语义图** → 才让 **AI 最小上下文切片** 与 **原子语义补丁** 落地。

---

## 2. 整体系统架构：人 × AI × 编译器的闭环

```mermaid
flowchart LR
    Human["人类架构师"] -->|"1. 编写 5% 公理 (Spec / Policy / Typestate)"| CSG["内容寻址语义图 (CSG)"]
    CSG <-->|"无损双向投影"| Text[".ax 规范文本 (Git 友好)"]
    AI["AI Coding Agent"] <-->|"2. Agent 编译器协议 (ACP): 上下文切片 / 原子补丁 / 类型洞"| Daemon["axiomd 增量编译器守护进程"]
    Daemon <--> CSG
    Daemon --> Verifier["三层验证引擎"]
    Verifier --> T0["Tier 0: 值语义 + 能力 + 信息流 (<50ms)"]
    Verifier --> T1["Tier 1: 内置 SMT 契约证明 (<300ms)"]
    Verifier --> T2["Tier 2: 确定性虚拟世界仿真 (<2s)"]
    T1 & T2 -->|"结构化最小反例 + 复现种子"| AI
    Verifier -->|"全部通过 (Proof-Carrying)"| Codegen["多目标自动切片后端"]
    Codegen --> Native["原生机器码 (CPU / SIMD)"]
    Codegen --> Wasm["WebAssembly (@client / @edge)"]
    Codegen --> GPU["GPU / NPU Kernel (@gpu)"]
```

---

## 3. 六大核心语言设计

### 支柱一：无生命周期内存安全 —— 可变值语义（MVS）+ 一等列式表

Rust 的 `'a` 生命周期之所以让人类和 AI 同时痛苦，根源在于允许“结构体里存可变/不可变引用”，形成了复杂的引用拓扑图。

Axiom 采取 **可变值语义（Mutable Value Semantics，借鉴 Hylo/Val）+ 关系型内存模型**：
1. **三种清晰的参数传递模式（零生命周期语法）**：
   - `x: T`：只读视图（不可逃逸，不能存入结构体）。
   - `mut x: T`：独占可变投影（严格单写无别名，不可逃逸）。
   - `take x: T`：所有权转移（用于 Socket、文件句柄、一次性状态令牌等线性/仿射资源）。
2. **用 `table` 替代指针图**：
   - 复杂图、树、缓存、实体关系不靠原始引用互相指，而是放入一等公民 `table`（底层自动采用 **SoA 列式内存布局**，带代际安全句柄 `Key<T>`）。
   - **红利**：没有悬垂指针、没有引用环、没有 GC 停顿；同时由于数据天然连续列式排布，编译器可自动做 **SIMD 向量化** 和 **GPU 零拷贝卸载**；更重要的是，**无指针别名让 SMT 形式化验证成功率飙升至 90% 以上**。

---

### 支柱二：公理即契约 —— 三层自动验证阶梯

形式化验证最大的误区是“妄图让证明器解决所有停机问题导致超时卡死”。Axiom 用**三层确定性阶梯**解决实用性：

1. **Tier 0（必过，`<50ms`，完全可判定）**：
   - 内存安全、线性资源不泄漏、`typestate` 合法状态转移、`uses`/`fails` 副作用封闭、信息流 `policy` 不越权、`@client`/`@server` 边界安全。
2. **Tier 1（自动 SMT 证明，`<300ms`，固定 Fuel 上限）**：
   - 每个函数可声明 `requires`（前置）、`ensures`（后置）、`invariant`（不变量）。
   - 编译器内置轻量 SMT 求解器，在严格算力上限内自动完成整数溢出、数组越界、守恒定律（如转账前后总额不变）的数学证明。
3. **Tier 2（确定性仿真引擎 DST，`<2s`，自动兜底）**：
   - 超出 SMT 算力边界的非线性逻辑、并发与分布式容错，自动进入 **确定性虚拟世界**。
   - 时间、随机数、网络丢包/乱序、磁盘掉电、协程调度全部由单个 64-bit `seed` 驱动。只要在 10,000 小时虚拟演练中触发一次竞态 Bug，引擎立刻把它**自动收缩（Shrink）为 3 步最小事件序列 + 1 个复现种子 `sim://0x9f3a...`**，2 毫秒内 100% 重现。

每个函数在 IDE 和 Code Review 视图中自动携带**可信徽章**：`[✓ Proven]` / `[◉ Sim-10k]` / `[⚠ Unchecked]`。

---

### 支柱三：超越 `needs` —— 信息流安全（Policy）+ 线性状态机（Typestate）

Blood 的 `needs { Db, Net }` 只能告诉你“函数碰了数据库和网络”，却防不住 AI 犯最致命的逻辑与安全错误：
- 把用户 A 的隐私数据发给了用户 B；
- 把未清洗的 HTTP 参数直接拼进 SQL；
- 对同一笔订单扣款两次。

Axiom 把这三类风险全部提升到**编译期类型系统**：
- **信息流策略（Information Flow Labels）**：数据自带污点与可见性标签，如 `Secret<Owner>`、`Tainted<Http>`。除非通过显式标注 `audit declassify` 的安全网关函数，否则 `Secret<u1>` 绝对无法写入归属 `u2` 的响应流或日志中。
- **线性状态机（Typestate）**：业务对象可声明有限状态流转，如 `Order<Draft> -> Order<Paid> -> Order<Shipped>`。消耗掉 `take order: Order<Draft>` 后原令牌即作废，从数学上杜绝重复扣款、跳过风控或非法状态跳转。

---

### 支柱四：专为 AI 设计的双面表示与原生 Agent 编译器协议（ACP）

传统编译器把人类和 AI 都当成“盯着终端看报错文本的人”。Axiom 内置 `axiomd` 守护进程，提供**原生 MCP / JSON-RPC 编译器协议**，彻底重塑 AI 写代码的方式：

1. **内容寻址语义图（CSG）+ 无损规范文本**：
   - Git 里存的是唯一规范格式的 `.ax` 文件（无格式争论、人类可读）；编译器内部所有符号按语义哈希 `#h(...)` 索引，改名零破坏、彻底消除重名幻觉与 import 地狱。
2. **五大 AI 原生编译器原语**：
   - `slice(symbol, token_budget)`：按预算返回编辑该函数所需的**最小完整依赖切片**（只含相关类型、公理契约、效应接口），Token 消耗直降 **10×**。
   - `patch(semantic_op)`：按 AST 语义节点做原子修改，不可能产生括号不匹配或缩进错乱，验证失败可自动事务回滚。
   - `hole_inspect(hole_id)`：支持代码里留类型洞 `?`，编译器直接告诉 AI 该处期望的精确类型、需满足的 SMT 约束、当前可用能力和作用域变量。
   - `verify(symbol)`：不吐冗长英文日志，直接返回**结构化反例（Minimal Counterexample + Unsat Core + Replay Seed）**。
   - `audit_view(diff)`：给人类审阅者自动生成 **公理变更摘要**——只要公理、安全策略和能力列表没变，AI 内部重构可以直接绿色放行。

---

### 支柱五：消灭 80% 胶水 —— 跨端切片 + 正交持久化 + 异构计算

真实软件最耗费 AI 精力的不是算法，而是维持前端、API、后端、数据库、缓存和 GPU 之间的一致性。

Axiom 用四个正交关键字统一全栈：
- `@server` / `@client` / `@edge` / `@gpu`：同一模块内声明执行域，编译器自动切割代码、生成零拷贝二进制 RPC 协议，并在编译期证明 `@server` 的敏感数据绝不会隐式越界传输到 `@client`。
- `durable table`：持久化即语言级表结构，编译器自动推导 Schema 演进与事务边界。
- `reactive`：派生视图自动具备细粒度增量计算能力，直接驱动原生 GPU UI 或 Web UI，无需手写状态同步与缓存失效代码。
- `@gpu parallel`：对列式 `table` 的纯计算循环直接编译为 Metal / Vulkan / CUDA Kernel，无别名语义保证天然无数据竞争。

---

### 支柱六：极简、无歧义、面向 Token 优化的规范语法

面向 LLM 的语法原则不是“越短越好（像 APL）”，而是**高信噪比、零上下文歧义、局部自包含**：
- 严禁隐式类型转换、严禁隐式全局可变状态、严禁宏魔法隐藏控制流（所有元编程必须展开为可见的显式契约）。
- 每一个函数头即完整文档：`输入模式 + 返回值 + 状态流转 + 能力 uses + 错误 fails + 契约 requires/ensures`。

---

## 4. 代码实战：45 行写完一个“防越权、防双花、数学证明守恒、自带实时 UI”的支付系统

下面这段 `.ax` 代码展示了 Axiom 如何把传统需要 1,000+ 行（TypeScript + Rust + SQL + Protobuf + 权限中间件 + 单测）的系统压缩为极简且可证明的单一模块：

```axiom
module billing

// 1. 正交持久化列式表（自动 SoA 内存布局 + 数据库持久化 + 安全句柄 Key<Account>）
@server durable table Accounts {
    owner: UserId,
    balance: u64,
    // 信息流策略：只有账户拥有者能读自己的敏感流水标签
    ssn_last4: Secret<owner, str>,
}

// 2. 线性状态机：非法状态转换和重复扣款在编译期即不可能发生
typestate Payment {
    Pending { from: Key<Account>, to: Key<Account>, amount: u64 }
    Settled { receipt: u128 }
    Rejected { reason: str }
}

// 3. 人类只写公理（签名 + 能力 + 契约），AI 填实现，编译器用 SMT 证明
@server
fn settle(
    take p: Payment<Pending>,
    actor: Auth<UserId>,
) -> Payment<Settled> | Payment<Rejected>
    uses { Accounts, Clock, AuditLog }          // 显式副作用能力（仿真时自动虚拟化）
    fails { AccountNotFound }                   // 显式错误域
    requires {
        p.amount > 0,
        p.from != p.to,
        Accounts[p.from].owner == actor.id,     // 鉴权不变量：只能转自己的钱
    }
    ensures |result| {
        // 数学守恒证明：无论成功或拒绝，两账户总余额绝对不变！
        Accounts[p.from].balance +% Accounts[p.to].balance
            == old(Accounts[p.from].balance +% Accounts[p.to].balance),
        // 成功时精确扣款并入账
        match result {
            Payment.Settled => Accounts[p.from].balance == old(Accounts[p.from].balance) - p.amount,
            Payment.Rejected => Accounts[p.from].balance == old(Accounts[p.from].balance),
        }
    }
{
    let src = Accounts.get(p.from)?;
    if src.balance < p.amount {
        return new Payment.Rejected { reason: "insufficient_funds" };
    }
    // 下面如果 AI 误写了 `AuditLog.write(src.ssn_last4)`，Tier 0 信息流检查直接报错阻断！
    Accounts[p.from].balance -= p.amount;
    Accounts[p.to].balance += p.amount;
    let id = AuditLog.record(p.from, p.to, p.amount, Clock.unix_seconds());
    new Payment.Settled { receipt: id }
}

// 4. 跨端实时 UI：编译器自动生成安全 RPC 与响应式增量订阅，禁止访问 Secret 字段
@client reactive fn BalanceCard(acct: Key<Account>, actor: Auth<UserId>) -> Ui {
    let bal = @server { Accounts[acct].balance }; // 自动边界切片 + 权限校验
    new Card { Text("Balance: {bal}") }
}
```

### AI 收到的是什么？—— 结构化反例协议（ACP）示例

假如 AI 在 `settle` 里漏掉了 `Accounts[p.to].balance += p.amount` 或忘记防 `u64` 溢出，编译器**不会**只抛一句模糊的编译错误，而是向 Agent 返回极精炼的结构化诊断：

```json
{
  "symbol": "billing.settle#9c4e1a",
  "status": "PROOF_FAILED",
  "tier": "SMT_T1",
  "violated_clause": "ensures[0]: total_balance_conserved",
  "minimal_counterexample": {
    "p.amount": 1,
    "old(Accounts[p.from].balance)": 10,
    "old(Accounts[p.to].balance)": 18446744073709551615,
    "fault": "u64_overflow on Accounts[p.to].balance += p.amount"
  },
  "suggested_constraints": [
    "add guard: Accounts[p.to].balance <= U64.MAX - p.amount",
    "or switch balance type to u128 / CheckedU64"
  ]
}
```

AI **不需要猜、不需要打日志、不需要跑 5 遍测试**，看一眼反例就知道是目标账户余额接近 `u64::MAX` 导致加法溢出，一步精准修复并通过数学证明。

---

## 5. 务实的四阶段工程落地路线图

再惊艳的语言如果只停留在纸面也没有意义。Axiom 可以用 **Rust 作为自举宿主机**，按“先跑通杀手级闭环，再逐步扩全栈”的策略分 4 步落地：

1. **Phase 1 — 核心内核与 AI 闭环 MVP（2～4 周）**
   - 实现词法/语法解析、规范格式化器、内容寻址语义图（SQLite/内存版）。
   - 实现 **Tier 0 检查器**（MVS 值语义、`mut`/`take`、显式 `uses`/`fails`、`typestate`）。
   - 接入 Z3 / 轻量 SMT 求解器跑通 **Tier 1 `requires`/`ensures` 自动证明 + JSON 反例输出**。
   - 做出第一个真正可用的 **MCP/CLI Agent 编译器接口 (`axiom check --json` / `axiom slice`)** + 字节码/Cranelift 执行后端。
2. **Phase 2 — 信息流安全 + 确定性仿真引擎 DST（4～6 周）**
   - 加入 `Secret<Owner>` / `Tainted` 静态信息流污点追踪。
   - 构建内置 **确定性虚拟世界运行时**（虚拟时钟、虚拟网络/故障注入、全量种子回放 + 自动用例收缩）。
3. **Phase 3 — 列式表 `table` + 高性能原生/Wasm 后端（6～8 周）**
   - 一等公民 `table` 与代际句柄 `Key<T>`，自动 SoA 内存布局与 LLVM/Cranelift 原生代码生成。
   - 支持 WebAssembly 输出，跑通性能基准对标 Rust / Blood。
4. **Phase 4 — 跨端切片 (`@client/@server/@gpu`) + 语言自举**
   - 实现前后端自动切片与 RPC 生成、正交持久化 `durable`、GPU 并行内核生成。
   - 用 Axiom 自身配合 AI Agent 完成编译器自举（Dogfooding）。

---

> [!TIP]
> **为什么这是一门“最适合用 AI 来造”的语言？**  
> 一旦 **Phase 1** 跑通，我们就可以立刻让 AI Agent 借助 `axiomd` 的结构化反例和契约证明来反向加速 Axiom 自己的标准库与自举编译器开发，形成正向飞轮。
