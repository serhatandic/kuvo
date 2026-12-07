# Kuvo on a small computer

How the box stays light on a small computer: what runs all the time and what starts only when needed.

- The resident owns the box's local services. The keeper and the coding-agent holders stay available with it.
- A session, a due wake-up or an operation that actually uses OpenCode can start OpenCode. On the Rust box it parks about three minutes after its last conversation becomes idle.
- Ordinary lists, settings, usage and model pickers neither start it nor prolong its idle deadline. Reading the Agents, MCP and Skills settings pages uses the engine only if it is already running.
- An explicit OpenCode provider discovery or sign-in can start it; a turn or question keeps it running until the work is done.
- An agent that stays at low priority from launch is deliberate: an unprivileged process cannot raise its nice value back, and children started after a promotion would inherit the wrong class.
- Chrome starts when a browser tool or view needs it and closes after ten idle minutes, even if an agent's MCP connection remains open.

## The idle budget

300 MiB of peak summed PSS and 5% of one CPU core averaged over five minutes of idle, on a 2-CPU, 2 GB computer with no swap and an empty home. PSS divides shared pages among the processes mapping them; RSS is only for comparison. A CPU reading from the container includes short-lived upkeep jobs and the sampler. The sampler is left out of the memory total. `scripts/measure-idle-box.mjs` takes the measurement.
