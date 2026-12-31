# Receiver drain supervisor

Run one foreground supervisor per receiver home. Start it at boot and arrange
for your process manager to restart it after a crash. It scans immediately
on every start and needs no browser visit or incoming wake.

Build with Rust 1.89 or newer on Linux.

```sh
cargo build --locked --offline
WAKE=/absolute/receiver WAKE_HOME=/absolute/home \
    ./target/debug/drain /absolute/controller 'fixed argument'
```

Use the sender's provisioned receiver home. The supervisor runs
`"$WAKE" drain /absolute/controller 'fixed argument'` directly with the
inherited environment and working directory. Arguments are literal.

Each scan waits for the receiver to exit. After success, the supervisor
waits five seconds. Launch errors, signals and nonzero exits cause retries
after 5, 10, 20, 40, then 60 seconds until success. A hung drain stalls
polling. There is no timeout or catch-up burst.

The receiver owns all durable state and excludes overlapping work across
restarts. Keep the controller in the foreground with standard input open
to preserve its lock. A crash can repeat an effect before the receiver
records completion, so the controller must be idempotent.
