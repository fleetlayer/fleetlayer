package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.KeyLogStanding
import ai.fleetlayer.mobile.app.RecoveryKit
import ai.fleetlayer.mobile.app.RootStanding
import ai.fleetlayer.mobile.core.KeyLog
import ai.fleetlayer.mobile.core.PlaneRootProblem
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.coroutines.cancellation.CancellationException

private val monoValue = Type.body.mono().copy(letterSpacing = 0.sp, lineHeight = 22.sp)

/**
 * The fleet's plane root, shown as "Recovery kit" (sc-9574, sc-11335, docs/plane-root.md): made here on a plane without one, with the operator's setup
 * code and this phone's secure-hardware key; where it stands; and recovery with the kit. A plane waiting for its owner
 * (a hosted cell, docs/plane-identity.md) is set up here first, with the same code.
 */
@Composable
fun PlaneRootSettings(back: () -> Unit, push: (Route) -> Unit = {}) {
    val model = LocalModel.current
    val roots = remember(model.client) { model.planeRoots() }
    var standing by remember { mutableStateOf<RootStanding?>(null) }
    var problem by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    var setupCode by remember { mutableStateOf("") }
    var recoveryCode by remember { mutableStateOf("") }
    var recovering by remember { mutableStateOf(false) }
    val binding = remember(model.client) { model.sealingKeyBinding() }
    var reading by remember { mutableStateOf(false) }
    var keyLog by remember { mutableStateOf<KeyLogStanding?>(null) }
    var vouching by remember { mutableStateOf<KeyLogStanding.NotVouched?>(null) }

    fun run(work: suspend () -> Unit) {
        busy = true
        problem = null
        model.rootWork {
            try {
                work()
            } catch (e: CancellationException) {
                throw e
            } catch (e: PlaneRootProblem) {
                problem = e.message
            } catch (e: Exception) {
                problem = "Couldn't reach the control plane."
            } finally {
                busy = false
            }
        }
    }
    // Where the key log's key stands: a control plane that can't say leaves its section out, never the whole screen.
    suspend fun keyLogStanding() {
        val made = standing as? RootStanding.Made
        keyLog = if (made?.admin == true) {
            try {
                roots?.keyLog()?.standing(made.state)
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                null
            }
        } else {
            null
        }
    }
    // After the kit is made, this admin phone vouches for the key log at once, as the command line's `init` does, but only
    // the first time: a key that changed since an earlier binding waits for the person to look at it. Recover never
    // vouches by itself (as `recover` doesn't): the fleet existed before, so the control plane could have hidden the
    // bindings that would show its key changed, and the screen offers Vouch for the key log for the person to tap.
    suspend fun vouchOnceMade() {
        val made = standing as? RootStanding.Made
        if (made?.admin == true) roots?.keyLog()?.vouchFirstTime(made.state)
        keyLogStanding()
    }
    fun refresh() = run {
        standing = roots?.standing()
        keyLogStanding()
    }
    LaunchedEffect(roots) { if (roots != null) refresh() }

    Pushed("Recovery kit", back) {
        FormScroll {
            when (val s = standing) {
                null -> if (problem == null && roots != null) {
                    Box(Modifier.fillMaxSize().padding(top = 40.dp)) { Spinner(Modifier.align(Alignment.Center)) }
                }
                RootStanding.Waiting -> {
                    val unavailable = roots?.unavailable()
                    FormSection(footer = unavailable ?: "Find the code on your account page. This phone then makes your fleet's recovery kit and keeps its admin key, unlocked with $presenceCheck.") {
                        row { FieldRow(it, "Setup code", setupCode, { setupCode = it }, FieldKind.SECRET) }
                    }
                    // The code stays filled in: the next step takes the same one.
                    ActionButton("Set up", busy, enabled = unavailable == null && setupCode.isNotBlank()) {
                        run { standing = roots?.setUp(setupCode) }
                    }
                }
                is RootStanding.None -> {
                    FormSection(footer = "Check it matches the ID on your control plane's page.") {
                        row { ValueRow(it, "Control plane", s.plane, mono = true) }
                    }
                    val unavailable = roots?.unavailable()
                    FormSection(footer = unavailable ?: "Ask whoever runs your fleet's control plane for the code. This phone then keeps your fleet's admin key, unlocked with $presenceCheck.") {
                        row { FieldRow(it, "Setup code", setupCode, { setupCode = it }, FieldKind.SECRET) }
                    }
                    ActionButton("Make the recovery kit", busy, enabled = unavailable == null && setupCode.isNotBlank()) {
                        run {
                            model.rootKit = roots?.make(s.plane, setupCode)
                            setupCode = ""
                            standing = roots?.standing()
                            vouchOnceMade()
                        }
                    }
                }
                is RootStanding.Made -> {
                    FormSection {
                        row { ValueRow(it, "Control plane", s.plane, mono = true) }
                        row { ValueRow(it, "Fleet key", s.state.root, mono = true) }
                        row { ValueRow(it, "Version", "${s.state.version}") }
                        row { ValueRow(it, "Admin devices", "${s.state.admins.size}") }
                        row { ValueRow(it, "This phone", if (s.admin) "Admin" else if (s.keyGone) "Key missing" else "Not an admin") }
                    }
                    if (s.admin) FormSection { row { PushRow(it, "Browsers") { push(Route.Browsers) } } }
                    if (s.admin && binding != null) {
                        FormSection(
                            footer = if (reading) {
                                "Your machines seal each new summary to this phone too."
                            } else {
                                "Your machines' summaries are sealed. This lets this phone open them, with $presenceCheck."
                            },
                        ) {
                            row {
                                ButtonRow(it, "Read sealed summaries here", enabled = !busy && !reading) {
                                    run {
                                        binding.bind()
                                        reading = true
                                    }
                                }
                            }
                        }
                    }
                    if (s.admin) KeyLogSection(keyLog, enabled = !busy) { vouching = it }
                    if (s.keyGone) {
                        FormSection {
                            row {
                                FormRow(it) {
                                    Txt(
                                        "Your fleet lists this phone as an admin, but its key isn't here: a phone restored from a backup can't sign. Keep the old phone until another admin device or the kit replaces it.",
                                        Type.body, colours.warnInk,
                                    )
                                }
                            }
                        }
                    }
                    FormSection(header = "Recover", footer = "Makes this phone the only admin device. The kit stops working, and you get a new one.") {
                        row { FieldRow(it, "FLR1-…", recoveryCode, { recoveryCode = it }, FieldKind.SECRET) }
                        row { ButtonRow(it, "Recover", colours.red, enabled = !busy && recoveryCode.isNotBlank()) { recovering = true } }
                    }
                }
            }
            if (roots == null) {
                FormSection { row { FormRow(it) { Txt("This phone can't keep your fleet's admin key.", Type.body, colours.secondary) } } }
            }
            problem?.let { p ->
                FormSection { row { FormRow(it) { Txt(p, Type.body, colours.red) } } }
                FormSection { row { ButtonRow(it, "Try again", enabled = !busy) { refresh() } } }
            }
        }
    }
    if (recovering) {
        Confirm(
            "Recover with this kit?",
            "Every other admin device stops being one.",
            "Recover",
            act = {
                run {
                    model.rootKit = roots?.recover(recoveryCode)
                    recoveryCode = ""
                    standing = roots?.standing()
                    keyLogStanding()
                }
            },
            dismiss = { recovering = false },
        )
    }
    vouching?.let { v ->
        Confirm(
            if (v.previous != null) "Vouch for the key log's new key?" else "Vouch for key log key ${KeyLog.id(v.key)}?",
            v.previous?.let {
                "It replaced ${KeyLog.id(it)}. Vouch only if you or whoever runs your control plane changed it."
            } ?: "Your machines then check signed records against it.",
            "Vouch",
            destructive = v.previous != null,
            act = {
                run {
                    roots?.keyLog()?.vouch(v.key)
                    keyLogStanding()
                }
            },
            dismiss = { vouching = null },
        )
    }
    model.rootKit?.let { KitSheet(it) { model.rootKit = null } }
}

/**
 * Whether one of the fleet key's admins vouches for the control plane's key log key (sc-12411): the footer says where
 * it stands, and the button comes back whenever no current admin vouches for the key served now.
 */
@Composable
private fun KeyLogSection(standing: KeyLogStanding?, enabled: Boolean, vouch: (KeyLogStanding.NotVouched) -> Unit) {
    when (standing) {
        is KeyLogStanding.Vouched -> FormSection(footer = "Your machines check signed records against this key.") {
            row { ValueRow(it, "Key log", KeyLog.id(standing.key), mono = true) }
        }
        is KeyLogStanding.NotVouched -> FormSection(
            footer = if (standing.previous != null) {
                "Your control plane's key log key changed from ${KeyLog.id(standing.previous)} to ${KeyLog.id(standing.key)}. Your machines don't check signed records until an admin vouches for the new key."
            } else {
                "Your machines don't check signed records yet. Vouch for the key log to turn that on."
            },
            footerColour = colours.warnInk,
        ) {
            row { ButtonRow(it, "Vouch for the key log", enabled = enabled) { vouch(standing) } }
        }
        is KeyLogStanding.NoKey, null -> {}
    }
}

/** The recovery kit, shown once: the code, and the page to print or keep in a password manager. */
@Composable
private fun KitSheet(kit: RecoveryKit, dismiss: () -> Unit) {
    val copy = rememberSecretCopier()
    val share = rememberSecretSharer()
    var copied by remember { mutableStateOf(false) }
    HideFromScreenshots()
    // Closed only on purpose: nothing shows the kit again.
    var closing by remember { mutableStateOf(false) }
    Sheet("Recovery kit", fraction = 0.92f, dismiss = { closing = true }, trailing = SheetButton("Done", prominent = true) { closing = true }) {
        FormScroll {
            if (kit.uncertain) {
                FormSection {
                    row {
                        FormRow(it) {
                            Txt(
                                (kit.why?.let { "The control plane refused it ($it), and may still have kept it." }
                                    ?: "The control plane's answer was lost, so it may not have been taken.") +
                                    " Keep this kit anyway: if it was taken, it's the one that recovers your fleet. Settings › Recovery kit shows which once it's sure.",
                                Type.body, colours.warnInk,
                            )
                        }
                    }
                }
            }
            FormSection(footer = "Save it in your password manager or Files, or print it. This phone doesn't keep it.") {
                row {
                    FormRow(it) {
                        SelectionContainer { Txt(kit.code, monoValue) }
                    }
                }
            }
            ActionButton("Save the kit…", busy = false) { share(kit.text) }
            FormSection {
                row {
                    ButtonRow(it, "Copy the code") {
                        copy(kit.code)
                        copied = true
                    }
                }
            }
            if (copied) {
                // Only this phone can paste it: iOS keeps a copied secret off the Mac's clipboard.
                Notice(NoticeKind.SUCCESS, "Copied. Paste it on this phone within 2 minutes.", Modifier.padding(horizontal = Measure.cardSide))
            }
            FormSection {
                row {
                    FormRow(it) {
                        Column(Modifier.padding(vertical = 6.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                            SelectionContainer { Txt(kit.text, Type.footnote.mono(), colours.secondary) }
                        }
                    }
                }
            }
        }
    }
    if (closing) Confirm("Kept the kit?", "This phone won't show it again.", "Done", act = dismiss, dismiss = { closing = false })
}

/**
 * Copies a recovery code or kit as the platforms allow for secrets: this device only (no Universal Clipboard to a Mac
 * where agents run), marked sensitive (kept out of previews and keyboard history), and cleared after two minutes.
 */
@Composable
internal expect fun rememberSecretCopier(): (String) -> Unit

/**
 * Offers the recovery kit to the platform's share sheet, so the person can save it in their password manager or Files
 * on this phone. Kept off other devices where it can be (no AirDrop on iOS, where a Mac running agents may be nearby).
 */
@Composable
internal expect fun rememberSecretSharer(): (String) -> Unit

/** The screen's one action, as a full-width button below its fields, with a spinner while it works. */
@Composable
private fun ActionButton(title: String, busy: Boolean, enabled: Boolean = true, go: () -> Unit) {
    Spacer(Modifier.height(SECTION_GAP))
    BigButton(
        enabled = enabled && !busy,
        prominent = true,
        modifier = Modifier.padding(horizontal = Measure.cardSide).fillMaxWidth(),
        go = go,
    ) { ink ->
        if (busy) Spinner(colour = ink) else Txt(title, Type.headline, ink, maxLines = 1)
    }
}

/** Keeps the screen out of screenshots and the app switcher's picture while it shows, where the platform can. */
@Composable
internal expect fun HideFromScreenshots()
