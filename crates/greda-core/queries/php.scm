; PHP extraction — own-authored tree-sitter query (lane A).
;
; Convention (interpreted generically by parse::interpret, which knows only
; capture *roles*, never PHP node kinds): every pattern captures exactly one
; identifier node. The role is the capture name's base segment; `.name` marks it
; as the identifier of a definition/reference. The enclosing declaration span is
; recovered generically in Rust via the captured node's parent, and scope
; (namespace, containing class, containing callable) via byte containment.
;
; Blade note: `.blade.php` files are parsed with this same PHP grammar. The PHP
; grammar recognises `<?php … ?>` / `<?= … ?>` regions and extracts from them;
; Blade `{{ }}` echoes and `@directive`s fall outside those regions and are seen
; as opaque text, so calls written only inside `{{ }}` are not (yet) extracted.
; This is a documented best-effort limitation, not a bug.

; --- definitions -----------------------------------------------------------
(class_declaration     name: (name) @class.name)
(interface_declaration name: (name) @interface.name)
(enum_declaration      name: (name) @enum.name)
(trait_declaration     name: (name) @trait.name)
(function_definition   name: (name) @function.name)
; `member`: without a named class around it, the class is anonymous.
(method_declaration    name: (name) @member.name)

; --- namespace (file/region scope) -----------------------------------------
(namespace_definition (namespace_name) @namespace.name)

; --- inheritance -----------------------------------------------------------
(base_clause (name) @extends.name)
(class_interface_clause (name) @implements.name)

; --- imports ---------------------------------------------------------------
(namespace_use_clause (qualified_name) @import.name)
(namespace_use_clause (name) @import.name)

; --- call sites ------------------------------------------------------------
(function_call_expression function: (name) @call.name)
(function_call_expression function: (qualified_name (name) @call.name))
(member_call_expression   name: (name) @call.name)
(nullsafe_member_call_expression name: (name) @call.name)
(scoped_call_expression   name: (name) @call.name)
