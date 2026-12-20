import SwiftUI

private enum Palette {
    static let accent = Color(red: 0.13, green: 0.30, blue: 0.73)
    static let wash = Color(red: 0.93, green: 0.95, blue: 0.99)
    static let received = Color(white: 0.945)
    static let warning = Color(red: 0.52, green: 0.28, blue: 0.08)
}

struct MessengerShell: View {
    @Environment(\.scenePhase) private var phase
    @StateObject private var model = Conversation()

    var body: some View {
        Group {
            if model.page == .chat {
                ChatScreen(model: model)
            } else {
                VStack(spacing: 0) {
                    if model.page == .discover { discover } else { messages }
                    tabBar
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color.white.ignoresSafeArea())
        .preferredColorScheme(.light)
        .tint(Palette.accent)
        .onChange(of: phase, initial: true) { _, next in model.phaseChanged(next) }
        .task {
            while !Task.isCancelled {
                do { try await Task.sleep(for: .milliseconds(140)) } catch { break }
                model.poll()
            }
        }
    }

    private var discover: some View {
        listScreen("Discover") {
            section("Paired device") {
                if model.showPaired {
                    conversationRow(model.peerTitle, detail: model.pairedOnline ? "Online" : "Offline · reconnecting", id: "axon.discover.peer", kind: .paired, showStatus: true)
                } else {
                    HStack(alignment: .center, spacing: 13) {
                        ConversationIcon(size: 40, kind: .paired)
                        VStack(alignment: .leading, spacing: 4) {
                            Text(model.pairedConfigured ? "Looking for \(model.peerTitle)…" : "No paired device")
                                .font(.body.weight(.semibold))
                            Text(model.pairedConfigured ? "Keep Axon open on both devices." : "Axon doesn’t scan for other devices.")
                                .font(.subheadline).foregroundStyle(.secondary)
                        }
                        Spacer(minLength: 0)
                        if model.pairedConfigured { ProgressView().controlSize(.small).accessibilityHidden(true) }
                    }.padding(.vertical, 10)
                }
            }
            section("On this device") {
                localRow(detail: "Write and save notes on this device", id: "axon.discover.local")
            }
        }
    }

    private var messages: some View {
        listScreen("Messages") {
            if model.showPaired {
                section(model.pairedOnline ? "Paired · Online" : "Paired · Offline") {
                    conversationRow(model.peerTitle, detail: preview(model.pairedView), id: "axon.messages.peer", kind: .paired)
                }
            }
            section("On this device") {
                localRow(detail: preview(model.view), id: "axon.messages.local")
            }
        }
    }

    private func preview(_ view: SessionSnapshot?) -> String {
        guard let recent = view?.rows.last else { return "No messages yet" }
        if recent.side == 0 && recent.status == 1 { return "Not confirmed · \(recent.text)" }
        return recent.text
    }

    private func listScreen<Content: View>(_ title: String, @ViewBuilder content: () -> Content) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 23) {
                Text(title).font(.largeTitle.bold()).accessibilityAddTraits(.isHeader)
                    .padding(.bottom, 3)
                content()
            }
            .padding(.horizontal, 20).padding(.top, 19).padding(.bottom, 24)
            .frame(maxWidth: 580, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
        .frame(maxHeight: .infinity)
    }

    private func section<Content: View>(_ title: String, @ViewBuilder content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 5) {
            Text(title).font(.footnote.weight(.semibold)).foregroundStyle(.secondary)
                .accessibilityAddTraits(.isHeader)
            content()
            Divider().padding(.leading, 53)
        }
    }

    private func localRow(detail: String, id: String) -> some View {
        conversationRow("Local chat", detail: detail, id: id, kind: .local)
    }

    private func conversationRow(_ title: String, detail: String, id: String, kind: ChatKind, showStatus: Bool = false) -> some View {
        Button { model.openChat(kind) } label: {
            HStack(spacing: 13) {
                ConversationIcon(size: 40, kind: kind)
                VStack(alignment: .leading, spacing: 4) {
                    Text(title).font(.body.weight(.semibold)).foregroundStyle(.primary)
                    HStack(spacing: 5) {
                        if showStatus {
                            Circle().fill(model.pairedOnline ? Palette.accent : Color.secondary.opacity(0.5))
                                .frame(width: 6, height: 6).accessibilityHidden(true)
                        }
                        Text(detail).font(.subheadline).foregroundStyle(.secondary).lineLimit(2)
                    }
                }
                Spacer(minLength: 9)
                Image(systemName: "chevron.right").font(.footnote.weight(.semibold))
                    .foregroundStyle(.secondary).accessibilityHidden(true)
            }
            .padding(.vertical, 10)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier(id)
    }

    private var tabBar: some View {
        HStack(spacing: 0) {
            tab(.discover, title: "Discover", icon: "safari", selectedIcon: "safari.fill")
            tab(.messages, title: "Messages", icon: "bubble.left.and.bubble.right", selectedIcon: "bubble.left.and.bubble.right.fill")
        }
        .padding(.top, 3)
        .background(Color.white.ignoresSafeArea(edges: .bottom))
        .overlay(alignment: .top) { Divider() }
    }

    private func tab(_ page: MessengerPage, title: String, icon: String, selectedIcon: String) -> some View {
        let selected = model.page == page
        return Button { model.page = page } label: {
            VStack(spacing: 4) {
                Image(systemName: selected ? selectedIcon : icon)
                    .font(.system(size: 20)).accessibilityHidden(true)
                Text(title).font(.caption2.weight(selected ? .semibold : .regular))
            }
            .foregroundStyle(selected ? Palette.accent : Color.secondary)
            .frame(maxWidth: .infinity).frame(minHeight: 48)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(selected ? [.isSelected] : [])
        .accessibilityIdentifier("axon.tab.\(page.rawValue)")
    }
}

private struct ConversationIcon: View {
    let size: CGFloat
    let kind: ChatKind
    var body: some View {
        Image(systemName: kind == .paired ? "iphone" : "bubble.left")
            .font(.system(size: size * 0.43, weight: .medium))
            .foregroundStyle(Palette.accent)
            .frame(width: size, height: size)
            .background(Palette.wash, in: Circle())
            .accessibilityHidden(true)
    }
}

private struct ChatScreen: View {
    @ObservedObject var model: Conversation
    @FocusState private var focused: Bool
    private var rows: [SessionRow] { model.chatRows }
    private var tooLong: Bool { model.draft.utf8.count > NativeLab.limit }

    var body: some View {
        VStack(spacing: 0) {
            header
            if let problem = model.chatProblem { banner(problem) }
            else if !model.chatOnline { banner(model.chatKind == .local ? "Opening Local chat…" : "Paired device is offline. Reconnecting…") }
            GeometryReader { geometry in
                if rows.isEmpty {
                    emptyChat
                } else {
                    ScrollViewReader { reader in
                        ScrollView {
                            VStack(alignment: .leading, spacing: 14) {
                                ForEach(rows) { row in bubble(row, maxWidth: min(450, geometry.size.width * 0.79)) }
                                Color.clear.frame(height: 0).id("bottom").accessibilityHidden(true)
                            }
                            .padding(.horizontal, 16).padding(.vertical, 15)
                            .frame(maxWidth: 620).frame(maxWidth: .infinity)
                            .frame(minHeight: geometry.size.height, alignment: .bottom)
                        }
                        .scrollDismissesKeyboard(.interactively)
                        .defaultScrollAnchor(.bottom)
                        .onChange(of: rows.count) { _, _ in reader.scrollTo("bottom", anchor: .bottom) }
                        .onChange(of: focused) { _, value in if value { reader.scrollTo("bottom", anchor: .bottom) } }
                    }
                }
            }
            composer
        }
    }

    private var header: some View {
        HStack(spacing: 0) {
            Button { focused = false; model.closeChat() } label: {
                Image(systemName: "chevron.left").font(.system(size: 18, weight: .semibold))
                    .frame(width: 48, height: 51).contentShape(Rectangle())
            }
            .buttonStyle(.plain).foregroundStyle(Palette.accent)
            .accessibilityLabel(model.previousPage == .discover ? "Back to Discover" : "Back to Messages")
            .accessibilityIdentifier("axon.back")
            Spacer(minLength: 0)
            VStack(spacing: 3) {
                Text(model.chatKind == .local ? "Local chat" : model.peerTitle).font(.headline).accessibilityAddTraits(.isHeader)
                Text(model.chatKind == .local ? "Only on this device" : (model.pairedOnline ? "Online" : "Offline")).font(.caption).foregroundStyle(.secondary)
            }
            Spacer(minLength: 0)
            Color.clear.frame(width: 48, height: 1).accessibilityHidden(true)
        }
        .padding(.vertical, 2)
        .background(Color.white.ignoresSafeArea(edges: .top))
        .overlay(alignment: .bottom) { Divider() }
    }

    private func banner(_ detail: String) -> some View {
        HStack(spacing: 10) {
            Text(detail).font(.footnote)
            Spacer(minLength: 0)
            if !model.chatOnline && model.chatProblem != nil {
                Button("Try again", action: model.reconnect).font(.footnote.weight(.semibold))
                    .disabled(model.chatBusy)
            }
        }
        .padding(.horizontal, 16).padding(.vertical, 9)
        .background(Palette.wash)
    }

    private var emptyChat: some View {
        VStack(spacing: 7) {
            Text("No messages yet").font(.headline)
            Text(model.chatKind == .local ? "Write a note to get started." : "Send a message when the paired device is online.").font(.subheadline).foregroundStyle(.secondary)
        }
        .multilineTextAlignment(.center)
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func bubble(_ row: SessionRow, maxWidth: CGFloat) -> some View {
        let outgoing = row.side == 0
        return VStack(alignment: outgoing ? .trailing : .leading, spacing: 3) {
            Text(row.text).font(.body).textSelection(.enabled)
                .foregroundStyle(outgoing ? Color.white : .primary)
                .padding(.horizontal, 13).padding(.vertical, 9)
                .background(outgoing ? Palette.accent : Palette.received, in: RoundedRectangle(cornerRadius: 17))
            if outgoing {
                HStack(spacing: 8) {
                    switch row.status {
                    case 2: Text(model.chatKind == .local ? "Saved on this device" : "Received by peer").foregroundStyle(.secondary)
                    case 1:
                        Label("Not confirmed", systemImage: "exclamationmark.circle")
                            .foregroundStyle(Palette.warning)
                        Button("Retry") { model.retry(row) }.buttonStyle(.plain)
                            .fontWeight(.semibold).foregroundStyle(Palette.accent)
                            .padding(.vertical, 6).contentShape(Rectangle())
                            .disabled(!model.chatOnline || model.chatBusy)
                            .accessibilityLabel("Retry message")
                            .accessibilityIdentifier("axon.retry.\(row.id)")
                    default: Text("Pending").foregroundStyle(.secondary)
                    }
                }
                .font(.caption2)
                .padding(.trailing, 4)
            }
        }
        .frame(maxWidth: maxWidth, alignment: outgoing ? .trailing : .leading)
        .frame(maxWidth: .infinity, alignment: outgoing ? .trailing : .leading)
    }

    private var composer: some View {
        VStack(alignment: .leading, spacing: 5) {
            HStack(alignment: .bottom, spacing: 8) {
                TextField("Message", text: $model.draft, axis: .vertical)
                    .textFieldStyle(.plain).lineLimit(1...4).focused($focused)
                    .padding(.horizontal, 14).padding(.vertical, 10).frame(minHeight: 43)
                    .background(Color(white: 0.965), in: RoundedRectangle(cornerRadius: 22))
                    .overlay(RoundedRectangle(cornerRadius: 22)
                        .strokeBorder(tooLong ? Palette.warning : Color.primary.opacity(0.15)))
                    .accessibilityLabel("Message")
                    .accessibilityIdentifier("axon.composer")
                Button(action: model.send) {
                    Image(systemName: "arrow.up.circle.fill").font(.system(size: 34))
                        .foregroundStyle(model.canSend ? Palette.accent : Color(white: 0.73))
                        .frame(width: 44, height: 44)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain).disabled(!model.canSend)
                .accessibilityLabel("Send").accessibilityIdentifier("axon.send")
            }
            if tooLong {
                Text("Message is too long. Shorten it to send.")
                    .font(.caption).foregroundStyle(Palette.warning)
                    .accessibilityIdentifier("axon.composer.limit")
            } else if model.chatBusy && model.chatOnline {
                Text(model.chatKind == .local ? "Saving…" : "Sending…").font(.caption).foregroundStyle(.secondary)
            }
        }
        .padding(.horizontal, 14).padding(.vertical, 8)
        .background(Color.white.ignoresSafeArea(edges: .bottom))
        .overlay(alignment: .top) { Divider() }
    }
}
