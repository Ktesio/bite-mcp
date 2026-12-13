import Contacts
import XCTest
@testable import bite_helper

/// A contact's note needs the com.apple.developer.contacts.notes entitlement,
/// which bite does not have; asking for it, or reading it from a contact
/// fetched without it, raised in `-[CNContact note]` and aborted the helper on
/// every contacts search with a match. None of these tests touches the
/// contact store or asks for access.
final class ContactsBridgeTests: XCTestCase {
    func testContactKeysDoNotAskForTheNote() {
        let keys = contactKeys.compactMap { $0 as? String }
        XCTAssertEqual(keys.count, contactKeys.count, "every key is a plain key string")
        XCTAssertFalse(keys.contains(CNContactNoteKey))
        // The fields the handlers read are still fetched.
        for key in [
            CNContactIdentifierKey, CNContactGivenNameKey, CNContactFamilyNameKey,
            CNContactOrganizationNameKey, CNContactPhoneNumbersKey,
            CNContactEmailAddressesKey, CNContactUrlAddressesKey, CNContactBirthdayKey,
        ] {
            XCTAssertTrue(keys.contains(key), "missing \(key)")
        }
    }

    func testANoteThatIsAvailableIsReturned() {
        let c = CNMutableContact()
        c.givenName = "Ada"
        c.note = "met at the conference"
        let d = contactDict(c)
        XCTAssertEqual(d["note"] as? String, "met at the conference")
        XCTAssertEqual(d["first"] as? String, "Ada")
    }

    func testAnEmptyNoteIsLeftOut() {
        let c = CNMutableContact()
        c.givenName = "Ada"
        XCTAssertNil(contactDict(c)["note"])
    }

    func testAnUpdateWithANoteIsRefusedWhenTheNoteWasWithheld() throws {
        let refusal = try XCTUnwrap(contactNoteUpdateRefusal(
            ["id": "x", "first": "Ada", "note": "new note"], noteAvailable: false
        ))
        XCTAssertEqual(refusal.code, "invalid_params")
        XCTAssertEqual(refusal.app, "Contacts")
        XCTAssertTrue(refusal.message.contains("entitlement"))
        XCTAssertTrue(refusal.fix?.contains("Contacts app") == true)
    }

    func testAnUpdateWithoutANoteGoesAhead() {
        XCTAssertNil(contactNoteUpdateRefusal(["id": "x", "first": "Ada"], noteAvailable: false))
    }

    func testAnEmptyNoteIsRefusedTooSinceItWouldClearOne() {
        XCTAssertNotNil(contactNoteUpdateRefusal(["id": "x", "note": ""], noteAvailable: false))
    }

    func testACreateReplyDoesNotClaimTheNoteWasSaved() {
        let c = CNMutableContact()
        c.givenName = "Ada"
        c.note = "met at the conference"
        XCTAssertNil(createdContactDict(c)["note"])
        XCTAssertEqual(createdContactDict(c)["first"] as? String, "Ada")
    }

    func testAnUpdateWithANoteGoesAheadWhenTheNoteIsAvailable() {
        XCTAssertNil(contactNoteUpdateRefusal(["id": "x", "note": "new note"], noteAvailable: true))
    }
}
