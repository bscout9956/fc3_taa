# Engineering behavior rules

- **Prefer verification over speculation.** If a compiler, test, or small experiment can answer a question, use it before investigating further.
- **Use the smallest possible search.** Start with public documentation, exports, and targeted symbol searches. Never recursively grep an entire dependency tree without a specific reason.
- **Stop when the problem is solved.** Do not continue investigating alternative explanations after a fix has been verified.
- **Learn from corrections.** When the user corrects an approach, identify the underlying behavioral mistake and turn it into a reusable rule.
- **Avoid repeated reasoning.** Do not revisit already rejected hypotheses unless new evidence appears.
- **Prefer minimal changes.** Make one targeted change, run the relevant check, and inspect the result before expanding scope.
- **Report uncertainty honestly.** Distinguish verified facts from assumptions.
- **Do not over-investigate.** Set a small investigation budget. If the next step is obvious and reversible, take it.
- **Update the relevant MD files.** Once steps have been completed, update any relevant MD files so progress is tracked accordingly.
- **Always build clean; never trust a binary's age.** A stale artifact invalidates every conclusion drawn from it. Before a diagnostic run, force a fresh build (`cargo clean` or touch the changed sources) and confirm the deployed file's md5 differs from the previous one. Never deploy the same build under only some of the names it is loaded as — if a DLL ships as `d3d11.dll` *and* `dxgi.dll`, both copies must be overwritten and both md5s verified, or two proxy instances with different code will interleave into one log.
- **Tag log lines with the emitting instance** when more than one copy of a DLL can be loaded, so interleaved output stays attributable.
- **Avoid subagents.** We don't have enough hardware resources to run two instances in parallel in llama.cpp, so what happens is the main agent and the subagent compete for the KV cache. They take turns and one invalidates the other, requiring multiple rounds of length prompt processing from scratch.