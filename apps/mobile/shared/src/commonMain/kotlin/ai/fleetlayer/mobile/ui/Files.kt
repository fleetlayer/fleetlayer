package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.core.OutboxFile
import ai.fleetlayer.mobile.core.fileSize
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

/**
 * A file going with a message, or that went with one: its kind's symbol, its name on one line (cut in the middle, so
 * its end and extension show), and its size under it when it's known. Never opened on the phone: only named.
 */
@Composable
fun FileChip(name: String, size: Long?, modifier: Modifier = Modifier) {
    Row(
        modifier
            .widthIn(max = 240.dp)
            .heightIn(min = 44.dp)
            .background(colours.fillTertiary, RoundedCornerShape(10.dp))
            .padding(start = 10.dp, end = 12.dp, top = 6.dp, bottom = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Symbol(Symbols.doc, colours.secondary, 20.dp)
        Column(verticalArrangement = Arrangement.spacedBy(1.dp)) {
            BasicText(name, style = Type.footnote.copy(color = colours.label), maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
            if (size != null) Txt(fileSize(size), Type.caption, colours.secondary, maxLines = 1)
        }
    }
}

/** A message's files, one under another, at the end of the row. */
@Composable
fun FileRows(files: List<OutboxFile>, modifier: Modifier = Modifier) {
    if (files.isEmpty()) return
    Column(modifier, horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(5.dp)) {
        for (file in files) FileChip(file.name, file.size.toLong())
    }
}

/** The files a session's copy of a message names (`File:` lines), by name alone. */
@Composable
fun NamedFileRows(names: List<String>, modifier: Modifier = Modifier) {
    if (names.isEmpty()) return
    Column(modifier, horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(5.dp)) {
        for (name in names) FileChip(name, null)
    }
}
