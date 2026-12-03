import Foundation
import Security
import Testing
@testable import KuvoHelperKit

struct PasswordAuthorizationTests {
    @Test func interactiveAuthorizationRefusalRetainsTheActualStatus() {
        // Pure outcomes: no Keychain (fixture or real) and no macOS prompt.
        for status in [errSecUserCanceled, errSecAuthFailed, errSecInteractionNotAllowed, errSecNoSuchKeychain] {
            let attempted = HostKeychain.afterAuthorization(.refused(status)) {
                Issue.record("A failed interactive read must not try again")
                return .missing
            }
            #expect(attempted.read == .refused(status))
            #expect(attempted.denied == [errSecUserCanceled, errSecAuthFailed].contains(status))
        }
        let allowedOnce = HostKeychain.afterAuthorization(.found(Data())) { .refused(errSecAuthFailed) }
        #expect(allowedOnce.read == .refused(errSecAuthFailed))
        #expect(!allowedOnce.denied)
        #expect(KeychainMove.Failure.denied("fixture", errSecUserCanceled).reason == "denied")
        #expect(KeychainMove.Failure.refused("fixture", errSecAuthFailed).reason == "not-allowed")
    }
}
