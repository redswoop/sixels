# Checkout service

Orders come in, money moves, and *nobody* gets charged twice. See [the runbook](demo.md).

```mermaid
flowchart LR
    A[Browser] -->|POST /order| B(API)
    B --> C{Seen this key?}
    C -->|yes| D[Return old receipt]
    C -->|no| E[(Orders)]
    E --> F[Charge card]
    F --> G((Receipt))
```

Retries back off with jitter, so a client gives up after about $\sum_{k=0}^{4} 2^k = 31$ seconds:

$$t_k = \min\left(t_{max},\; 2^k t_0\right) \cdot \left(1 + \frac{U(0,1)}{2}\right)$$

| Endpoint | Method | p99 | Status |
|:--|:-:|--:|:--|
| `/order` | POST | 180 ms | ✓ healthy |
| `/receipt` | GET | 12 ms | ✓ healthy |
| `/refund` | POST | 2.4 s | needs work |

```rust
fn backoff(attempt: u32, base: Duration) -> Duration {
    let wait = base * 2u32.pow(attempt.min(5)); // then stop doubling
    wait.mul_f32(1.0 + rand::random::<f32>() / 2.0)
}
```

> [!WARNING]
> Never retry a charge without its idempotency key.
