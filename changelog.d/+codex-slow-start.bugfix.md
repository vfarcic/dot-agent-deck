## A Codex agent started on a busy machine no longer misses its messages for good

When the machine was too busy for the deck to answer an agent it had just started, the deck could stop typing its waiting-message notice into that agent, and messages stayed queued until you restarted it. The deck now checks again, after a few seconds at first, and delivers the messages once the machine catches up.
