import SwiftUI

/// Connect-an-agent pane. Upstream's installer silently rewrites 11 agent config
/// files; Greda does not. For each detected agent this shows the EXACT JSON, the
/// EXACT path, and a single explicit Connect button — and writes NOTHING until it
/// is pressed (ADR-0006). The friction is the feature. First screen a user sees.
struct ConnectView: View {
    @StateObject private var model = ConnectModel()
    @State private var pendingConnect: AgentConfig?
    @Environment(\.isSnapshot) private var isSnapshot
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(spacing: 0) {
            // Persistent Done bar — the sheet has no window chrome of its own, so
            // without this there is no way to dismiss it (Escape also maps here).
            if !isSnapshot {
                HStack {
                    Spacer()
                    Button("Done") { dismiss() }
                        .keyboardShortcut(.cancelAction)
                        .controlSize(.large)
                }
                .padding(.horizontal, Spacing.lg).padding(.vertical, Spacing.sm)
                Divider()
            }
            scroll
        }
        .background(ThemeColor.background)
    }

    private var scroll: some View {
        SnapshotAwareScroll {
            VStack(alignment: .leading, spacing: Spacing.xl) {
                header
                repositorySection
                agentsSection
                if let status = model.status {
                    HStack(alignment: .top, spacing: Spacing.sm) {
                        Image(systemName: "info.circle").foregroundStyle(ThemeColor.accent)
                        Text(status).font(Typography.callout).foregroundStyle(ThemeColor.textSecondary)
                    }
                    .padding(Spacing.md)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(ThemeColor.accentSubtle, in: RoundedRectangle(cornerRadius: Radii.control))
                }
            }
            .padding(Spacing.xl)
            .frame(maxWidth: 720, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
        .background(ThemeColor.background)
        .confirmationDialog(
            "Connect Greda to this agent?",
            isPresented: Binding(get: { pendingConnect != nil },
                                 set: { if !$0 { pendingConnect = nil } }),
            presenting: pendingConnect
        ) { agent in
            Button("Write \(agent.relativePath)") { model.connect(agent); pendingConnect = nil }
            Button("Cancel", role: .cancel) { pendingConnect = nil }
        } message: { agent in
            Text("Greda will write the MCP server entry to:\n\(model.targetPath(for: agent))\n\nExisting servers in the file are preserved.")
        }
    }

    // MARK: header

    private var header: some View {
        VStack(alignment: .leading, spacing: Spacing.xs) {
            Text("Connect an agent").font(Typography.title)
                .foregroundStyle(ThemeColor.textPrimary)
            Text("Greda shows the exact config it will write, the exact path, and a diff — then you click, per agent. No `curl | bash`, no auto-detecting eleven agents, no hooks. Nothing is written until you press Connect.")
                .font(Typography.callout)
                .foregroundStyle(ThemeColor.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    // MARK: repository

    private var repositorySection: some View {
        VStack(alignment: .leading, spacing: Spacing.sm) {
            SectionLabel("Repository", systemImage: "folder")
            Card {
                HStack(spacing: Spacing.md) {
                    VStack(alignment: .leading, spacing: Spacing.xxs) {
                        if let repo = model.repoURL {
                            Text(repo.lastPathComponent).font(Typography.headline)
                                .foregroundStyle(ThemeColor.textPrimary)
                            Text(repo.path).font(Typography.codeSmall)
                                .foregroundStyle(ThemeColor.textTertiary)
                                .lineLimit(1).truncationMode(.middle)
                        } else {
                            Text("No repository chosen").font(Typography.headline)
                                .foregroundStyle(ThemeColor.textPrimary)
                            Text("Greda takes a security-scoped bookmark — it never keeps a raw path.")
                                .font(Typography.caption).foregroundStyle(ThemeColor.textTertiary)
                        }
                    }
                    Spacer()
                    Button {
                        model.chooseFolder()
                    } label: {
                        Label(model.repoURL == nil ? "Choose folder…" : "Change…", systemImage: "folder.badge.plus")
                    }
                    .controlSize(.large)
                }
            }
        }
    }

    // MARK: agents

    private var agentsSection: some View {
        VStack(alignment: .leading, spacing: Spacing.md) {
            SectionLabel("Detected agents", systemImage: "sparkles")
            ForEach(AgentConfig.all) { agent in
                agentCard(agent)
            }
        }
    }

    private func agentCard(_ agent: AgentConfig) -> some View {
        Card {
            VStack(alignment: .leading, spacing: Spacing.md) {
                HStack(spacing: Spacing.sm) {
                    Image(systemName: agent.symbol)
                        .font(.system(size: 15, weight: .medium))
                        .foregroundStyle(ThemeColor.accent)
                        .frame(width: 26, height: 26)
                        .background(ThemeColor.accentSubtle, in: RoundedRectangle(cornerRadius: Radii.sm))
                    VStack(alignment: .leading, spacing: 1) {
                        Text(agent.displayName).font(Typography.headline)
                            .foregroundStyle(ThemeColor.textPrimary)
                        Text("Writes to \(agent.relativePath)").font(Typography.codeSmall)
                            .foregroundStyle(ThemeColor.textTertiary)
                    }
                    Spacer()
                    if agent.writable {
                        StatusPill("JSON · writable", tone: .success)
                    } else {
                        StatusPill("Not auto-writable", tone: .warning)
                    }
                }

                CodeBlock(code: agent.previewText, json: agent.isJSON, maxHeight: 150)

                HStack(spacing: Spacing.sm) {
                    if agent.writable {
                        Button {
                            pendingConnect = agent
                        } label: {
                            Label("Connect", systemImage: "arrow.right.circle.fill")
                        }
                        .buttonStyle(.borderedProminent)
                        .controlSize(.large)
                        .disabled(model.repoURL == nil)
                    }
                    if !agent.writable {
                        Text("Copy the snippet above and paste it into \(agent.relativePath) yourself — Greda won't write TOML.")
                            .font(Typography.caption).foregroundStyle(ThemeColor.textSecondary)
                            .fixedSize(horizontal: false, vertical: true)
                    } else if model.repoURL == nil {
                        Text("Choose a repository to enable Connect.")
                            .font(Typography.caption).foregroundStyle(ThemeColor.textTertiary)
                    } else if model.lastWritten?.hasSuffix(agent.relativePath) == true {
                        Label("Connected", systemImage: "checkmark.circle.fill")
                            .font(Typography.caption).foregroundStyle(ThemeColor.success)
                    }
                    Spacer()
                }
            }
        }
    }
}

#Preview("Connect") {
    ConnectView().frame(width: 760, height: 720).preferredColorScheme(.dark)
}
