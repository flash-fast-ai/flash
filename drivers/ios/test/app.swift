// A small app with one of everything, for `drivers/ios/test/run.py`.
import SwiftUI
import UserNotifications

@main
struct TestApp: App {
    var body: some Scene { WindowGroup { Home() } }
}

struct Home: View {
    @State private var name = ""
    @State private var password = ""
    @State private var notes = "first line"
    @State private var on = false
    @State private var asked = false
    @State private var taps = 0
    @State private var status = "ready"

    var body: some View {
        NavigationStack {
            Form {
                TextField("Name", text: $name).accessibilityIdentifier("name")
                SecureField("Password", text: $password).accessibilityIdentifier("password")
                TextEditor(text: $notes).accessibilityIdentifier("notes").frame(height: 60)
                Text("name=\(name) length=\(password.count)").accessibilityIdentifier("echo")
                Toggle("Dark coffee", isOn: $on).accessibilityIdentifier("coffee")
                Button("Tapped \(taps)") { taps += 1 }.accessibilityIdentifier("counter")
                Button("Not now") {}.disabled(true)
                Text("Hold me").frame(maxWidth: .infinity).contentShape(Rectangle())
                    .accessibilityIdentifier("hold").onLongPressGesture { status = "held" }
                Text(status).accessibilityIdentifier("status")
                Button("Ask") { asked = true }
                Button("Allow notifications") {
                    UNUserNotificationCenter.current().requestAuthorization(options: [.alert]) { ok, _ in
                        status = ok ? "allowed" : "refused"
                    }
                }
                NavigationLink("Long list") {
                    List(1..<1001) { Text("Row \($0)") }.navigationTitle("Rows")
                }
            }
            .navigationTitle("Test")
            .alert("Really?", isPresented: $asked) {
                Button("Yes") { status = "yes" }
                Button("No", role: .cancel) { status = "no" }
            }
            .onOpenURL { status = $0.absoluteString }
        }
    }
}
