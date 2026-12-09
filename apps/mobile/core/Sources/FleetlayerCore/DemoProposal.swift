/// The made-up proposal the iPhone's demo fleet and Fleetlayer Approve's pictures both show: a change to the fleet's
/// instructions, written as the control plane writes its detail (`crates/fleetlayer-control/src/proposals.rs`). One copy,
/// so the two apps' pictures can't drift apart; the shared Kotlin app keeps its own in `demo/Demo.kt`.
public enum DemoProposal {
    public static let detail = """
        FROM FLEETLAYER: docs on server proposes new fleet instructions for `everyone`, read by every agent on every machine in every session. Based on version 4 of that part.

        THE AGENT'S REASON (its own words, one line, not checked):
        Three sessions this week wrote dates as 12/03, which reads differently in different countries.

        THE CHANGE (built by Fleetlayer from the stored texts):
        --- everyone (version 4)
        +++ everyone (proposed)
        @@ -2,3 +2,4 @@
         Run the tests before you push.
        -Write dates however you like.
        +Write dates as 3 Dec 2026, never 12/03.
        +Times carry their zone.
         Ask before deleting anything.

        THE NEW TEXT IN FULL (139 bytes, about 35 tokens):
        Keep commits small.
        Run the tests before you push.
        Write dates as 3 Dec 2026, never 12/03.
        Times carry their zone.
        Ask before deleting anything.

        """
}
