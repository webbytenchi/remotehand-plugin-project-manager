# RemoteHand Project Manager

RemoteHand Project Manager is a RemoteHand plugin for project- and workspace-oriented workflows around the existing Editor and File Manager plugins.

Repository: `webbytenchi/remotehand-plugin-project-manager`

## Status

**v0.1.0 implementation in progress.**

The foundation is now active on the focused development branch. Current implemented behavior includes project-folder opening, hierarchical tree browsing, Editor handoff, project-scoped file actions, recent projects, lightweight filename/path filtering, and persistent per-project tree UI state.

## Purpose

Project Manager exists to give RemoteHand a project-level workspace without turning Editor into a full IDE or duplicating File Manager.

The ownership split is intentionally simple:

- **Editor** — opens, views, and edits individual files.
- **File Manager** — performs general filesystem browsing and file operations.
- **Project Manager** — understands that a folder is a project/workspace and manages project-oriented state and workflows.

Project Manager should complement Editor rather than absorb Editor responsibilities.

## Architecture Boundary

RemoteHand core remains generic and plugin-agnostic.

RemoteHand core owns generic platform capabilities such as:

- runtime
- plugin lifecycle and permissions
- storage
- Vault
- clipboard
- file dialogs
- notifications
- panels/sidebar infrastructure
- workspace and window management
- generic plugin-to-plugin / host APIs

Project Manager owns project-specific semantics such as:

- project roots
- project history
- project tree state
- project-specific navigation
- project-oriented search
- project actions
- project metadata
- project-to-Editor handoff

Project Manager should not add project-specific semantics to RemoteHand core merely to make implementation easier.

## Relationship to Editor

Editor should remain focused on editing and viewing files.

Project Manager may provide actions such as:

- open a selected file in Editor
- open multiple selected files in Editor
- reveal the currently edited file in the project tree
- remember the last selected project file
- restore project navigation state independently from Editor tab state

The integration should use generic RemoteHand/plugin capabilities rather than direct private coupling wherever practical.

Project Manager must not become the owner of Editor tabs, text editing, CSV editing, binary viewing, undo/redo, or other editor behavior.

## Relationship to File Manager

File Manager remains the general-purpose filesystem tool.

Project Manager should avoid becoming a second generic two-pane file manager.

Project Manager may still offer project-scoped file/folder operations where they are natural to project navigation, for example:

- create file
- create folder
- rename
- delete
- refresh
- copy path

Those actions should remain simple and project-scoped.

## Proposed v0.1.0 Scope

The initial milestone should stay deliberately small.

### 1. Open a project folder

Allow the user to choose a folder and treat it as the active project root.

A project does not initially require a custom project file or manifest. A normal folder is enough.

### 2. Recent projects

Remember recently opened project folders.

Possible behavior:

- show recent projects on the empty/start state
- reopen a project quickly
- remove stale entries
- gracefully handle moved or unavailable paths

### 3. Project tree

Display the active project as a hierarchical file/folder tree.

Expected basics:

- expand/collapse folders
- refresh
- sensible sorting
- selection
- keyboard navigation where practical
- preserve expansion state

### 4. Open in Editor

Opening a file from Project Manager should hand the file to the RemoteHand Editor plugin when Editor is installed and enabled.

If Editor is unavailable, Project Manager should fail gracefully rather than assume it exists.

### 5. Basic project-scoped file operations

Initial operations may include:

- New File
- New Folder
- Rename
- Delete
- Copy Path

These should be kept intentionally limited to avoid duplicating File Manager.

### 6. Filename filtering

Provide a lightweight filter/search box for quickly locating files by name/path inside the current project tree.

This is not yet full project-wide content search.

### 7. Persistent project UI state

Remember useful per-project state such as:

- expanded folders
- last selected item
- tree scroll position where practical

State should be stored using the normal plugin storage model.

## Explicit Non-Goals for v0.1.0

The first version is **not** intended to become a full IDE.

Do not include these merely because they are common in large development environments:

- language servers
- compilation systems
- debugger
- terminal ownership
- source-control engine
- package-manager abstraction
- build-system abstraction
- code intelligence
- symbol indexing
- formulas or spreadsheet behavior
- duplicate Editor functionality
- duplicate File Manager functionality

These can be reconsidered individually only when there is a concrete RemoteHand use case.

## Future Possibilities

Future versions may selectively add project-oriented capabilities such as:

### Project-wide content search

Search text across project files with:

- filename/path
- match preview
- line number
- open result in Editor

### Git awareness

Possible lightweight Git support:

- repository detection
- branch name
- changed/untracked indicators
- file status decorations
- open repository actions

Project Manager should not automatically grow into a full Git client.

### Project tasks

A future project may define convenient tasks such as:

- build
- test
- lint
- package
- run

Task execution should use generic RemoteHand job/terminal/process facilities rather than embedding a separate shell runtime into Project Manager.

### Favorites / bookmarks

Allow frequently used files or folders to be pinned within a project.

### Project metadata

Optional project metadata could later support:

- display name
- preferred start folder
- task definitions
- ignored paths
- project-specific UI state

A custom metadata file should only be introduced if normal folder-based behavior becomes insufficient.

### Remote Access / Web Client / PWA

A project abstraction may eventually be useful to the planned RemoteHand remote-access direction.

Project Manager should therefore avoid assumptions that only make sense for a permanently local desktop UI.

## Initial UX Direction

A simple first layout could be:

```
┌──────────────────────────────────────────┐
│ Project Name                       ⋯     │
├──────────────────────────────────────────┤
│ 🔎 Filter files...                      │
├──────────────────────────────────────────┤
│ ▾ src                                   │
│   ▾ components                          │
│       App.tsx                            │
│       Sidebar.tsx                        │
│   main.ts                                │
│ ▾ scripts                               │
│   build-windows.ps1                     │
│ README.md                               │
└──────────────────────────────────────────┘
```

The project tree should be the primary interface.

The plugin should feel lightweight and consistent with existing RemoteHand plugins rather than resembling a complete IDE shell.

## First Acceptance Target

A good first end-to-end acceptance test for v0.1.0 would be:

1. Open Project Manager.
2. Choose a local project folder.
3. Confirm the folder appears as a hierarchical tree.
4. Expand and collapse folders.
5. Select a text file.
6. Open it in Editor.
7. Close/reopen Project Manager.
8. Confirm the recent project is available.
9. Reopen the project.
10. Confirm useful tree state is restored.

If this flow is reliable, the plugin already provides meaningful value without unnecessary scope.

## Security and Permissions

Project Manager should request only the permissions needed for its implemented features.

General rules:

- respect RemoteHand plugin permission boundaries
- never receive Vault passphrase, master key, or session key
- do not bypass generic host APIs for convenience
- validate filesystem paths before destructive actions
- make destructive operations explicit
- do not execute project content automatically merely because a folder was opened

Opening a project must not implicitly run scripts, tasks, hooks, or repository commands.

## Development Workflow

Follow the established RemoteHand-family workflow:

```
main
→ focused temporary branch
→ small purposeful commits
→ Papa pulls locally
→ automated validation
→ one focused manual acceptance test at a time
→ docs/version preparation
→ final branch validation
→ fast-forward/merge to main
→ verify exact main SHA
→ rebuild from exact main
→ package
→ SHA256
→ annotated tag
→ verify tag object + peeled commit
→ publish only after explicit Papa approval
→ verify live GitHub assets/digests
→ delete temporary branches
```

Windows instructions should use PowerShell and `npm.cmd` where applicable.

Plugin packaging should follow the same proven patterns used by the other RemoteHand plugins once the implementation stack is established.

## Versioning

The first implementation milestone is expected to target:

```
v0.1.0
```

No version should be tagged or published until the implementation has completed the normal validation and acceptance process.

## Current Decision

Project Manager development has resumed and the v0.1.0 foundation is being validated.

The current implementation keeps project semantics inside the plugin and uses generic RemoteHand host APIs for folder selection, plugin-to-plugin opening, storage, and clipboard access. The next steps are acceptance testing, final v0.1.0 polish, and the normal RemoteHand release workflow.
