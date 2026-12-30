# 0006: Apache-2.0 with the LLVM exception

**Status:** accepted; confirmed as final by the project owner on 2026-12-30.

| | MIT | Apache-2.0 | Apache-2.0 with LLVM exception |
|---|---|---|---|
| Patent grant | no | yes | yes |
| Conditions on compiled programs that contain our runtime | notice | notice | none |

FLASH copies its runtime into every program. Under MIT or plain Apache-2.0, everyone who ships a FLASH
program would have to include our notice. The exception removes that. LLVM and Swift have the same
problem and use comparable terms.
