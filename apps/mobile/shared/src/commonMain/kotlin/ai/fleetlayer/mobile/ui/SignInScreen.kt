package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.ConnectForm
import ai.fleetlayer.mobile.app.Invite
import ai.fleetlayer.mobile.app.JoinForm
import ai.fleetlayer.mobile.app.JoinStage
import ai.fleetlayer.mobile.app.Lock
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.launch

/**
 * The first screen, and the sheet that adds one more fleet (`adding`): the fleet's address, then signing in at its
 * sign-in service, or a device token from `fleetlayer admin device add` for a fleet that doesn't sign devices in yet.
 */
@Composable
fun ConnectScreen(adding: Boolean = false) {
    val model = LocalModel.current
    val form = remember { ConnectForm(model) }
    val scope = rememberCoroutineScope()
    val onService = remember { FocusRequester() }
    val startPage = LocalStartPage.current
    var showsToken by remember { mutableStateOf(startPage == "signin.token") }
    // The pictures of joining a chain (`-demoPage signin.join`, `.asked`, `.numbers`): each step, with nothing sent.
    val joinPicture = startPage?.takeIf { it.startsWith("signin.join") && !adding }
    val join = remember { JoinForm(model).also { form -> joinPicture?.let(form::picture) } }
    var joining by remember { mutableStateOf(joinPicture != null) }
    // The pictures of the sign-in service's field (`-demoPage signin.service`): an address typed, Sign in tapped.
    if (startPage == "signin.service" && !adding) {
        LaunchedEffect(Unit) {
            form.address = "fleet.example.com"
            form.signIn()
        }
    }
    // The picture of a QR code from `fleetlayer up` just scanned (`-demoPage signin.pair`): the question it asks.
    // `signin.pair.long`: the same with a host long enough to wrap, which drops the headline to the smaller size.
    // `signin.pair.relay`: a code from a computer that connects through Fleetlayer's relay.
    if ((startPage == "signin.pair" || startPage == "signin.pair.long" || startPage == "signin.pair.relay") && !adding) {
        val host = when (startPage) {
            "signin.pair.long" -> "studio-workstation-2.tailnet-abc123.ts.net:8443"
            "signin.pair.relay" -> "k7m2qx4fpa.fleetlayer.link"
            else -> "laptop.tail1234.ts.net"
        }
        LaunchedEffect(Unit) { form.prefill(Invite("https://$host", "flp_" + "a".repeat(32))) }
    }
    // A link that named a fleet (ConnectLink): its address in the field. Signing in stays the person's tap.
    LaunchedEffect(model.invited) { model.takeInvited()?.let(form::prefill) }
    LaunchedEffect(form.focusService) {
        if (form.focusService) {
            // The field comes in with the same change, so it's there to focus a frame or two later.
            for (attempt in 1..3) {
                withFrameNanos {}
                if (runCatching { onService.requestFocus() }.isSuccess) break
            }
            form.focusService = false
        }
    }
    // A link from `fleetlayer up` with a pairing code: one question in place of the form.
    form.pairing?.let {
        PairingQuestion(form, adding)
        return
    }
    Column(Modifier.fillMaxSize().background(colours.background).then(if (adding) Modifier else Modifier.statusBarsPadding())) {
        if (!adding) {
            // What the app is for, in the reader's words, then the two ways in.
            Column(Modifier.padding(start = Measure.side + 0.6.dp, end = Measure.side, top = 58.dp)) {
                Txt(SIGN_IN_TITLE, Type.largeTitle.size(Type.body.fontSize * (28f / 17f)).copy(lineHeight = Type.body.lineHeight * (33.4f / 20.3f)))
                Spacer(Modifier.height(6.dp))
                Txt(if (joining) JOIN_LINE else SIGN_IN_LINE, Type.body, colours.secondary)
                // The headline and the form read as two groups.
                Spacer(Modifier.height(16.dp))
            }
        }
        FormScroll {
            if (joining) {
                JoinSteps(join)
                if (join.stage == JoinStage.Code && !join.working) QuietLink("Sign in instead") { joining = false }
            } else if (material) {
                MaterialSignIn(form, onService, showsToken, adding)
            } else {
                FormSection(header = "Fleet", gap = if (adding) 13.dp else 21.dp) {
                    row { FieldRow(it, "fleet.example.com", form.address, { text -> form.address = text }, FieldKind.ADDRESS) }
                }
                if (form.asksForService) {
                    FormSection(header = "Sign-in service", footer = "Where you sign in to this fleet.") {
                        row { FieldRow(it, "signin.example.com", form.service, { text -> form.service = text }, FieldKind.ADDRESS, focus = onService) }
                    }
                }
                Spacer(Modifier.height(SECTION_GAP + 1.dp))
                BigButton(
                    enabled = form.canSignIn,
                    prominent = true,
                    modifier = Modifier.padding(horizontal = Measure.cardSide).fillMaxWidth(),
                    go = { scope.launch { form.signIn() } },
                ) { ink ->
                    if (form.working) Spinner(colour = ink) else Txt("Sign in", Type.headline.size(Type.body.fontSize * (19f / 17f)), ink, maxLines = 1)
                }
                form.problem?.let { problem -> SectionFooter { Txt(problem, Type.footnote, colours.red, Modifier.padding(top = 6.dp)) } }
                if (form.offersDemo) {
                    FormSection(footer = "Made-up sessions that stay on this phone.", gap = SECTION_GAP + 1.dp) {
                        row { ButtonRow(it, "Look around a demo fleet", enabled = !form.working, centred = true) { scope.launch { form.demo() } } }
                    }
                }
                if (showsToken) {
                    FormSection(header = "Device token", gap = if (form.offersDemo) 24.dp else SECTION_GAP + 1.dp) {
                        row { FieldRow(it, "fld_…", form.token, { text -> form.token = text }, FieldKind.SECRET) }
                        row { place ->
                            FormRow(place) {
                                BigButton(enabled = form.canConnect, prominent = false, height = 34.dp, go = { scope.launch { form.connect() } }) { ink ->
                                    Txt("Connect", Type.body, ink, maxLines = 1)
                                }
                            }
                        }
                    }
                }
            }
            if (!joining) {
                // A device that's already the person's gives this phone a code: joining their chain signs it in too.
                if (model.joinUnavailable == null) {
                    QuietLink("Join with a code", top = if (showsToken) 20.dp else 28.dp, bottom = if (showsToken) 16.dp else 0.dp) {
                        join.address = form.address
                        joining = true
                    }
                }
                // For a fleet that doesn't sign devices in yet: a quiet link, under everything else.
                if (!showsToken) QuietLink(USE_TOKEN, top = if (model.joinUnavailable == null) 4.dp else 28.dp) { showsToken = true }
            }
        }
    }
}

/** A quiet link under a form: accent words, centred. */
@Composable
private fun QuietLink(title: String, top: androidx.compose.ui.unit.Dp = 28.dp, bottom: androidx.compose.ui.unit.Dp = 16.dp, go: () -> Unit) {
    if (material) return MaterialTextLink(title, top, bottom, go = go)
    Box(Modifier.fillMaxWidth().padding(top = top, bottom = bottom), contentAlignment = Alignment.Center) {
        Txt(title, Type.footnote, colours.accent, Modifier.clickable(onClick = go).padding(8.dp), maxLines = 1)
    }
}

private const val SIGN_IN_TITLE = "Answer your agents from anywhere"
private const val SIGN_IN_LINE = "Sign in to your fleet, or look around a demo fleet first."
private const val JOIN_LINE = "Join with a code from your other device."
private const val USE_TOKEN = "Use a device token"

/**
 * The sign-in form in Material, on Android: outlined fields with their labels on the border, Sign in filled, the demo
 * tonal, the device token's field and Connect when asked for. The same words and states as the iPhone's form.
 */
@Composable
private fun MaterialSignIn(form: ConnectForm, onService: FocusRequester, showsToken: Boolean, adding: Boolean) {
    val scope = rememberCoroutineScope()
    Column(Modifier.padding(horizontal = Measure.side, vertical = if (adding) 16.dp else 8.dp)) {
        MaterialField("Fleet", "fleet.example.com", form.address, { form.address = it }, FieldKind.ADDRESS)
        if (form.asksForService) {
            Spacer(Modifier.height(8.dp))
            MaterialField("Sign-in service", "signin.example.com", form.service, { form.service = it }, FieldKind.ADDRESS, help = "Where you sign in to this fleet.", focus = onService)
        }
        Spacer(Modifier.height(16.dp))
        BigButton(enabled = form.canSignIn, prominent = true, modifier = Modifier.fillMaxWidth(), height = 48.dp, go = { scope.launch { form.signIn() } }) { ink ->
            if (form.working) Spinner(colour = ink) else Txt("Sign in", Type.body.weight(FontWeight.SemiBold), ink, maxLines = 1)
        }
        form.problem?.let { problem -> Txt(problem, Type.footnote, colours.red, Modifier.padding(top = 8.dp)) }
        if (form.offersDemo) {
            Spacer(Modifier.height(24.dp))
            BigButton(enabled = !form.working, prominent = false, modifier = Modifier.fillMaxWidth(), height = 48.dp, go = { scope.launch { form.demo() } }) { ink ->
                Txt("Look around a demo fleet", Type.body.weight(FontWeight.Medium), ink, maxLines = 1)
            }
            Txt("Made-up sessions that stay on this phone.", Type.footnote, colours.secondary, Modifier.fillMaxWidth().padding(top = 8.dp), align = TextAlign.Center)
        }
        if (showsToken) {
            Spacer(Modifier.height(24.dp))
            MaterialField("Device token", "fld_…", form.token, { form.token = it }, FieldKind.SECRET)
            Spacer(Modifier.height(8.dp))
            BigButton(enabled = form.canConnect, prominent = false, modifier = Modifier.fillMaxWidth(), height = 48.dp, go = { scope.launch { form.connect() } }) { ink ->
                Txt("Connect", Type.body.weight(FontWeight.Medium), ink, maxLines = 1)
            }
        }
    }
}

/**
 * "Connect to laptop.tail1234.ts.net?": what a QR code from `fleetlayer up` asks (sc-11018). The host is the headline,
 * exactly as it will be used, its port too; Connect trades the link's one-time code for this phone's place in the fleet, and Cancel forgets
 * the code. A code for a fleet the phone has pinned to another server key ([ConnectForm.pairingNewKey], sc-11359) warns
 * instead, with Cancel the button and "Connect anyway" the quiet link.
 */
@Composable
private fun PairingQuestion(form: ConnectForm, adding: Boolean) {
    val scope = rememberCoroutineScope()
    val host = form.pairingHost ?: return
    Column(
        Modifier.fillMaxSize().background(colours.background).then(if (adding) Modifier else Modifier.statusBarsPadding())
            .padding(horizontal = Measure.cardSide),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Spacer(Modifier.weight(1f))
        // The whole host, port and all: any page can open this link, so a short name ("my-bank") could be anyone's. For
        // the same reason the link never names the computer. A relay host's random label means nothing to the person,
        // so the headline says only that it goes through the relay, and the host, in full, is something to check
        // against what `fleetlayer up` printed. The words never vouch that the code came from the person's own
        // computer: a page can open a link to anyone's relay name (sc-12893, hosted audit).
        if (form.pairingThroughRelay) {
            HostHeadline("Connect to a computer through Fleetlayer's relay?")
            Spacer(Modifier.height(8.dp))
            Txt("Check that your computer shows:", Type.subheadline, colours.secondary, align = TextAlign.Center)
            // The host on a line of its own, in the face the app uses for code (0 and o, 1 and l apart), never broken:
            // it's compared character by character (craftsman, #620).
            OneLine(host, Type.subheadline.mono())
        } else {
            HostHeadline("Connect to ${form.pairingHostWrapped ?: host}?")
        }
        Spacer(Modifier.height(18.dp))
        // A fleet pinned here to another key (sc-11359): a warning, with Cancel the button and connecting the quiet way.
        val newKey = form.pairingNewKey
        Txt(
            when {
                newKey -> "This code is for $host, but a different computer is answering there than the one this phone knows. Continue only if you've just moved or rebuilt that computer and ran fleetlayer phone on it."
                form.pairingAgain -> "This adds this phone to that computer again, as a new device."
                else -> "You'll answer that computer's agents from this phone. Connect only to a computer of your own."
            },
            Type.body,
            if (newKey) colours.label else colours.secondary,
            align = TextAlign.Center,
        )
        form.problem?.let { problem ->
            Spacer(Modifier.height(14.dp))
            Txt(problem, Type.footnote, colours.red, align = TextAlign.Center)
        }
        Spacer(Modifier.weight(1f))
        val connect = { scope.launch { form.pair() }; Unit }
        BigButton(enabled = !form.working, prominent = true, modifier = Modifier.fillMaxWidth(), go = if (newKey) form::dismissPairing else connect) { ink ->
            when {
                newKey -> Txt("Cancel", Type.headline.size(Type.body.fontSize * (19f / 17f)), ink, maxLines = 1)
                form.working -> Spinner(colour = ink)
                else -> Txt("Connect", Type.headline.size(Type.body.fontSize * (19f / 17f)), ink, maxLines = 1)
            }
        }
        Spacer(Modifier.height(6.dp))
        Box(
            Modifier.fillMaxWidth().height(50.dp).clickable(remember { MutableInteractionSource() }, indication = null, enabled = !form.working) {
                if (newKey) connect() else form.dismissPairing()
            },
            contentAlignment = Alignment.Center,
        ) {
            when {
                !newKey -> Txt("Cancel", Type.body, colours.accent, maxLines = 1)
                form.working -> Spinner(colour = colours.accent)
                else -> Txt("Connect anyway", Type.body, colours.accent, maxLines = 1)
            }
        }
        Spacer(Modifier.height(24.dp))
    }
}

/** `text` on one line, its type shrunk until it fits the width rather than wrapped or cut. */
@Composable
private fun OneLine(text: String, style: TextStyle) {
    val measurer = rememberTextMeasurer(cacheSize = 2)
    BoxWithConstraints(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
        val width = constraints.maxWidth
        val scale = remember(text, width) {
            val natural = measurer.measure(text, style, maxLines = 1, softWrap = false).size.width
            if (natural <= width || natural == 0) 1f else width.toFloat() / natural
        }
        val sized = style.copy(fontSize = style.fontSize * scale, lineHeight = style.lineHeight * scale, color = colours.label)
        BasicText(text, style = sized, softWrap = false, maxLines = 1)
    }
}

/**
 * The pairing question's headline: large while the host fits on two lines at this width, the smaller title size past
 * that, so a long host never stands as a wall of large type.
 */
@Composable
private fun HostHeadline(text: String) {
    val large = Type.largeTitle.copy(fontSize = Type.largeTitle.fontSize * (24f / 34f), lineHeight = Type.largeTitle.lineHeight * (24f / 34f))
    val small = Type.headline.copy(fontSize = 22.sp, lineHeight = 26.2.sp, letterSpacing = (-0.26f / 22f).em)
    val measurer = rememberTextMeasurer(cacheSize = 2)
    BoxWithConstraints(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
        val width = constraints.maxWidth
        val lines = remember(text, width) { measurer.measure(text, large, constraints = Constraints(maxWidth = width)).lineCount }
        Txt(text, if (lines > 2) small else large, align = TextAlign.Center)
    }
}

/**
 * Covers the app until the person unlocks it with Face ID, Touch ID or the phone's passcode, and again each time it
 * comes back from the background (the shell tells [Lock] when it goes and comes back).
 */
@Composable
fun LockCover(lock: Lock, enabled: Boolean) {
    val scope = rememberCoroutineScope()
    LaunchedEffect(enabled) { lock.unlock(enabled) }
    if (!lock.covers(enabled)) return
    // On iOS a text field with the focus is the system's own text view, drawn above everything Compose draws: the
    // message being written showed over the cover and took Unlock's taps (sc-13466). The words stay in the box.
    val focus = LocalFocusManager.current
    val keyboard = LocalSoftwareKeyboardController.current
    LaunchedEffect(Unit) { letGoOfText(focus, keyboard) }
    Box(
        Modifier
            .fillMaxSize()
            .background(colours.background)
            // Nothing under it can be pressed.
            .clickable(remember { MutableInteractionSource() }, indication = null) {},
        contentAlignment = Alignment.Center,
    ) {
        BigButton(enabled = !lock.asking, prominent = true, go = { scope.launch { lock.unlock(enabled) } }) { ink ->
            Row(Modifier.padding(horizontal = 12.dp), verticalAlignment = Alignment.CenterVertically) {
                Symbol(Symbols.presence, ink, 19.dp)
                Spacer(Modifier.width(8.dp))
                Txt("Unlock", Type.body.weight(FontWeight.Medium), ink, maxLines = 1)
            }
        }
    }
}
