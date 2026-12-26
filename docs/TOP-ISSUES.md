# Top visual issues

| Priority | Issue | Evidence and next check |
| --- | --- | --- |
| 1 | **Weak anti-aliasing during camera motion.** Terrain edges still look stepped during pans. | Live 1440p pan measured 61% history at the road crest and 74% inside the road. Only 2% of edge samples had zero history. Test coverage reconstruction at moving depth edges. [Same-frame zoom](../evidence/fc3_motion_edge_1440/edge-zoom.png) · [Pan clip](../evidence/fc3_motion_edge_1440/pan-ab.mp4) |
| 2 | **Reflex sight jitter and smear.** The housing can jitter and the glass can leave a trail. The targeted glass mask is capture-only. | Compare the housing and glass separately across all four Rook phases and during a pan. [Lens crop](../evidence/fc3_phase_confidence_live/operator-reflex-lens-smear.png) · [Weapon-swap A/B](../evidence/fc3_rect_sight_1440/ab/rectangular-sight-zoom-pair-10.png) |
| 3 | **NPC ghosting.** Some characters leave pose trails. Automatic matching is opt-in and covers known draw layouts. | Capture an unprofiled walker and check which draws match and where depth rejects history. [Reported trail](../evidence/fc3_phase_confidence_live/operator-npc-smear.png) · [Gaztown A/B](../evidence/fc3_gaztown_auto/gaztown-npc-ab.mp4) |
| 4 | **Shimmer on swaying foliage.** Moving leaves still shimmer with the camera held still. | Record the same foliage crop with the normal resolve and Force accept as a diagnostic control. Check visible trails alongside shimmer. [Operator clip](../evidence/fc3_phase_confidence_live/operator-foliage-toggle.mp4) · [Stationary A/B](../evidence/fc3_phase_confidence_live/stationary-ab.mp4) |

The sky history guard is enabled by default. The operator reported no visible sky smearing in the latest normal-launch test. [In-motion screenshot](../evidence/fc3_phase_confidence_live/operator-sky-guard-motion.png)

When validating a fix, capture evidence through the game harness. Save a labeled A/B zoom, a short compressed clip for motion issues, and the measurements. Keep raw frames only while analyzing them. Update this list with the result. [Technical notes](CURRENT-ISSUES.md)
