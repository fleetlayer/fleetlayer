import Foundation
import Testing

@testable import FleetlayerCore

@Suite struct FilesInAMessage {
    private func message(files: [OutboxFile]? = nil) -> OutboxMessage {
        OutboxMessage(id: "m-12345678", to: "planning@server", text: "look", createdAt: .now, ifStatusChangedAt: nil, files: files)
    }

    /// The control plane's `link::file_name` cases: the phone shows the name the agent gets.
    @Test func aFileIsNamedAsTheControlPlaneNamesIt() {
        #expect(sayFileName("plan.md") == "plan.md")
        #expect(sayFileName("../../etc/passwd") == "passwd")
        #expect(sayFileName("C:\\Users\\sam\\report.pdf") == "report.pdf")
        #expect(sayFileName(".env") == "env")
        #expect(sayFileName("a\u{202E}b.txt") == "a_b.txt")
        #expect(sayFileName("my   notes (2).txt") == "my notes (2).txt")
        #expect(sayFileName("résumé.pdf") == "résumé.pdf")
        #expect(sayFileName("...") == nil)
        #expect(sayFileName("/") == nil)
        let long = sayFileName(String(repeating: "a", count: 300) + ".csv")!
        #expect(long.utf8.count == 100 && long.hasSuffix(".csv"))
        #expect(sayFileName(String(repeating: "é", count: 80))!.utf8.count <= 100)
    }

    @Test func aSayCarriesItsFilesAsTheyAre() throws {
        let hello = Data("hello".utf8)
        let file = try #require(SayFile(name: "../notes.txt", bytes: hello))
        #expect(file.name == "notes.txt")
        let body = String(decoding: APIRequest.say(message(), files: [file]).body ?? Data(), as: UTF8.self)
        #expect(body.contains(hello.base64EncodedString()) && body.contains(#""name":"notes.txt""#))
        #expect(!String(decoding: APIRequest.say(message()).body ?? Data(), as: UTF8.self).contains("files"))
        #expect(SayFile(name: "big.bin", bytes: Data(count: SayFile.maxBytes + 1)) == nil)
    }

    @Test func aMessageWhoseFileIsGoneIsNotSentWithoutIt() async {
        let client = Client(Scripted { _ in (200, #"{"done":"typed"}"#) })
        var outbox = Outbox()
        outbox.enqueue(message(files: [OutboxFile(name: "plan.md", stored: "", size: 3)]))
        let sender = Sender(client, outbox: outbox) { _ in }
        await sender.pictures { _ in nil }
        await sender.drain()
        if case .failed(let why) = await sender.outbox.messages.first?.state { #expect(why.contains("file")) } else { Issue.record("not failed") }
    }

    @Test func anOutboxKeepsItsFilesAndOneFromBeforeFilesStillLoads() throws {
        let m = message(files: [OutboxFile(name: "plan.md", stored: "k1.file", size: 3)])
        let read = try JSONDecoder().decode(OutboxMessage.self, from: JSONEncoder().encode(m))
        #expect(read.files == m.files)
        let old = #"{"id":"m-1","to":"a@b","text":"hi","createdAt":0,"state":{"queued":{}},"unanswered":false}"#
        #expect(try JSONDecoder().decode(OutboxMessage.self, from: Data(old.utf8)).files == nil)
    }

    @Test func theLinesANodeTypesForFilesAreShownAsTheFiles() {
        let inbox = "/home/sam/.local/state/fleetlayer/inbox/s1"
        let said = "Look at these\nFile: \(inbox)/3f9a1c2e7b4d8a60-f1-plan.md\nFile: \(inbox)/3f9a1c2e7b4d8a60-f2-log (1).txt"
        #expect(spoken(said) == "Look at these")
        #expect(sentFiles(said) == ["plan.md", "log (1).txt"])
        #expect(spoken("Both\nFile: \(inbox)/3f9a1c2e7b4d8a60-f1-a.csv\nPicture:[Image #2]") == "Both")
        #expect(spoken("File: \(inbox)/1733470000-ab12cd-f1-a.csv") == "")
        #expect(spoken("File: /etc/passwd") == "File: /etc/passwd")
        let middle = "File: \(inbox)/3f9a1c2e7b4d8a60-f1-a.csv\nand then this"
        #expect(spoken(middle) == middle && sentFiles(middle).isEmpty)
        // A line typed to look like one: outside an inbox, with a reordering character, or numbered from nought.
        for typed in ["File: /tmp/x/3f9a1c2e7b4d8a60-f1-a.csv", "File: \(inbox)/3f9a1c2e7b4d8a60-f1-a\u{202E}vsc.exe", "File: \(inbox)/3f9a1c2e7b4d8a60-f0-a.csv"] {
            #expect(sentFiles(typed).isEmpty && spoken(typed) == typed)
        }
    }

    @Test func whatASessionTakesComesFromItsNode() throws {
        let caps = #"{"say":{"pictures":{"max":4},"files":{"max":2,"maxBytes":1000,"totalBytes":3000}}}"#
        let session = Session(node: "server", sessionId: "s1", tab: "s1", capabilities: try JSONDecoder().decode(Capabilities.self, from: Data(caps.utf8)))
        #expect(session.takesFiles && session.mostFiles == 2 && session.fileBytes == 1000 && session.attachedBytes == 3000)
        #expect(AttachLimits(session, pictures: true) == AttachLimits(pictures: 4, pictureBytes: session.pictureBytes, files: 2, fileBytes: 1000, total: 3000))
        let old = Session(node: "server", sessionId: "s2", tab: "s2")
        #expect(!old.takesFiles && old.mostFiles == 0)
    }

    @Test func aPictureIsToldByItsFirstBytesAndASizeReadsPlainly() {
        #expect(pictureLike(Data([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 1, 2])))
        #expect(pictureLike(Data([0, 0, 0, 0x18]) + Data("ftypheic".utf8)))
        #expect(!pictureLike(Data("%PDF-1.7 ....".utf8)))
        // TIFF, and the raw photos built on it, and JPEG XL: drawn afresh too, never sent with their metadata.
        #expect(pictureLike(Data([0x49, 0x49, 0x2A, 0x00, 8, 0, 0, 0])) && pictureLike(Data([0x4D, 0x4D, 0x00, 0x2A])))
        #expect(pictureLike(Data([0, 0, 0, 0x0C, 0x4A, 0x58, 0x4C, 0x20, 0x0D, 0x0A, 0x87, 0x0A])))
        #expect(pictureFileName("IMG_1.HEIC") == "IMG_1.jpg" && pictureFileName(nil) == "picture.jpg")
        #expect(fileSize(812 * 1024) == "812 KB" && fileSize(5 << 20) == "5.0 MB" && fileSize(10) == "1 KB")
    }
}
