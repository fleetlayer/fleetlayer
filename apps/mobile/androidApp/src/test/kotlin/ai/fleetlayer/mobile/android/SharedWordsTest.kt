package ai.fleetlayer.mobile.android

import org.junit.Test
import org.junit.Assert.assertEquals

/** What another app shares as words fills the message box (sc-12757). */
class SharedWordsTest {
    @Test
    fun aLinkComesWithThePagesTitleAboveIt() {
        assertEquals("Release checklist\nhttps://docs.example.com/release", sharedWords("https://docs.example.com/release", "Release checklist"))
    }

    @Test
    fun aTitleAlreadyInTheTextIsntAddedTwice() {
        assertEquals("Release checklist https://docs.example.com/release", sharedWords("Release checklist https://docs.example.com/release", "Release checklist"))
    }

    @Test
    fun plainTextKeepsItsSubjectOut() {
        // A subject with plain text is often the sending app's own name for the share, not part of what was said.
        assertEquals("The build fails at the migration step.", sharedWords(" The build fails at the migration step. \n", "Note"))
    }

    @Test
    fun nothingSharedAsWordsLeavesTheBoxEmpty() {
        assertEquals("", sharedWords(null, "Screenshot"))
    }
}
