package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.RecoveryKit
import ai.fleetlayer.mobile.app.RootStanding
import ai.fleetlayer.mobile.core.PlaneRootProblem
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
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
 * The fleet's plane root (sc-9574, docs/plane-root.md): made here on a plane without one, with the operator's setup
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
                problem = "Couldn't reach the plane."
            } finally {
                busy = false
            }
        }
    }
    fun refresh() = run { standing = roots?.standing() }
    LaunchedEffect(roots) { if (roots != null) refresh() }

    Pushed("Plane root", back) {
        FormScroll {
            when (val s = standing) {
                null -> if (problem == null && roots != null) {
                    Box(Modifier.fillMaxSize().padding(top = 40.dp)) { Spinner(Modifier.align(Alignment.Center)) }
                }
                RootStanding.Waiting -> {
                    val unavailable = roots?.unavailable()
                    FormSection(footer = unavailable ?: "From your account page. This phone makes the plane's recovery kit and becomes its root's admin, with $presenceCheck.") {
                        row { FieldRow(it, "Setup code", setupCode, { setupCode = it }, FieldKind.SECRET) }
                        row {
                            // The code stays filled in: the root that follows takes the same one.
                            ButtonRow(it, "Set up the plane", enabled = !busy && unavailable == null && setupCode.isNotBlank()) {
                                run { standing = roots?.setUp(setupCode) }
                            }
                        }
                    }
                }
                is RootStanding.None -> {
                    FormSection(footer = "Check it's the ID your plane's page shows.") {
                        row { ValueRow(it, "Plane", s.plane, mono = true) }
                    }
                    val unavailable = roots?.unavailable()
                    FormSection(footer = unavailable ?: "From your plane's operator. This phone becomes the root's admin, with $presenceCheck.") {
                        row { FieldRow(it, "Setup code", setupCode, { setupCode = it }, FieldKind.SECRET) }
                        row {
                            ButtonRow(it, "Make the root", enabled = !busy && unavailable == null && setupCode.isNotBlank()) {
                                run {
                                    model.rootKit = roots?.make(s.plane, setupCode)
                                    setupCode = ""
                                    standing = roots?.standing()
                                }
                            }
                        }
                    }
                }
                is RootStanding.Made -> {
                    FormSection {
                        row { ValueRow(it, "Plane", s.plane, mono = true) }
                        row { ValueRow(it, "Root", s.state.root, mono = true) }
                        row { ValueRow(it, "Version", "${s.state.version}") }
                        row { ValueRow(it, "Admins", "${s.state.admins.size}") }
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
                    if (s.keyGone) {
                        FormSection {
                            row {
                                FormRow(it) {
                                    Txt(
                                        "The root lists this phone, but its key isn't here: a phone restored from a backup can't sign for the root. Keep the old phone until another admin or the kit replaces it.",
                                        Type.body, colours.orange,
                                    )
                                }
                            }
                        }
                    }
                    FormSection(header = "Recovery kit", footer = "Makes this phone the only admin. The kit stops working, and you get a new one.") {
                        row { FieldRow(it, "FLR1-…", recoveryCode, { recoveryCode = it }, FieldKind.SECRET) }
                        row { ButtonRow(it, "Recover", colours.red, enabled = !busy && recoveryCode.isNotBlank()) { recovering = true } }
                    }
                }
            }
            if (roots == null) {
                FormSection { row { FormRow(it) { Txt("This phone can't hold a plane's admin key.", Type.body, colours.secondary) } } }
            }
            problem?.let { p ->
                FormSection { row { FormRow(it) { Txt(p, Type.body, colours.red) } } }
                FormSection { row { ButtonRow(it, "Try again", enabled = !busy) { refresh() } } }
            }
        }
    }
    if (recovering) {
        Confirm(
            "Recover the plane?",
            "Every other admin device stops being one.",
            "Recover",
            act = {
                run {
                    model.rootKit = roots?.recover(recoveryCode)
                    recoveryCode = ""
                    standing = roots?.standing()
                }
            },
            dismiss = { recovering = false },
        )
    }
    model.rootKit?.let { KitSheet(it) { model.rootKit = null } }
}

/** The recovery kit, shown once: the code, and the page to print or keep in a password manager. */
@Composable
private fun KitSheet(kit: RecoveryKit, dismiss: () -> Unit) {
    val copy = rememberSecretCopier()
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
                                (kit.why?.let { "The plane refused it ($it), and may still have kept it." }
                                    ?: "The plane's answer was lost, so it may not have been taken.") +
                                    " Keep this kit until Plane root shows otherwise: it works if it was taken.",
                                Type.body, colours.orange,
                            )
                        }
                    }
                }
            }
            FormSection(footer = "Print it or save it in your password manager. This phone doesn't keep it.") {
                row {
                    FormRow(it) {
                        SelectionContainer { Txt(kit.code, monoValue) }
                    }
                }
                row { ButtonRow(it, "Copy the code") { copy(kit.code) } }
                row { ButtonRow(it, "Copy the kit") { copy(kit.text) } }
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

/** Keeps the screen out of screenshots and the app switcher's picture while it shows, where the platform can. */
@Composable
internal expect fun HideFromScreenshots()
