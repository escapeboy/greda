#!/usr/bin/env python3
"""Emit an unsigned 'Blast radius' .shortcut (WFWorkflow plist).

A user-library shortcut with one Run Shell Script action that calls
`greda blast-radius` on the recorded current repo. This is what makes
`shortcuts run "Blast radius"` resolvable from a terminal — App Shortcuts
(AppShortcutsProvider) are surfaced to Spotlight/Siri but NOT to the
`shortcuts` CLI, so the terminal-runnable form is a library shortcut.

Usage: make-blast-shortcut.py <greda-bin> <repo> <project> <out.plist>
"""
import plistlib, sys

greda, repo, project, out = sys.argv[1:5]
script = f'{greda} blast-radius {repo} --project {project}'

action = {
    "WFWorkflowActionIdentifier": "is.workflow.actions.runshellscript",
    "WFWorkflowActionParameters": {
        "Script": script,
        "Shell": "/bin/zsh",
        "InputType": "Text",
        "Input": {"Value": {"string": "", "attachmentsByRange": {}},
                  "WFSerializationType": "WFTextTokenString"},
    },
}

workflow = {
    "WFWorkflowActions": [action],
    "WFWorkflowClientVersion": "2607.0.2.5",
    "WFWorkflowMinimumClientVersion": 900,
    "WFWorkflowMinimumClientVersionString": "900",
    "WFWorkflowHasOutputFallback": False,
    "WFWorkflowHasShortcutInputVariables": False,
    "WFWorkflowIcon": {
        "WFWorkflowIconStartColor": 946986751,
        "WFWorkflowIconGlyphNumber": 61440,
    },
    "WFWorkflowImportQuestions": [],
    "WFWorkflowInputContentItemClasses": [
        "WFAppStoreAppContentItem", "WFArticleContentItem", "WFContactContentItem",
        "WFDateContentItem", "WFEmailAddressContentItem", "WFFolderContentItem",
        "WFGenericFileContentItem", "WFImageContentItem", "WFiTunesProductContentItem",
        "WFLocationContentItem", "WFDCMapsLinkContentItem", "WFAVAssetContentItem",
        "WFPDFContentItem", "WFPhoneNumberContentItem", "WFRichTextContentItem",
        "WFSafariWebPageContentItem", "WFStringContentItem", "WFURLContentItem",
    ],
    "WFWorkflowTypes": ["NCWidget", "WatchKit"],
}

with open(out, "wb") as f:
    plistlib.dump(workflow, f, fmt=plistlib.FMT_BINARY)
print(f"wrote {out}")
