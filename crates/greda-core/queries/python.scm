; Python extraction — own-authored tree-sitter query (lane A).
; Same capture convention as php.scm. Methods vs free functions are decided
; generically in Rust by class containment, so every `def` is captured as
; `function.name`.

; --- definitions -----------------------------------------------------------
(class_definition    name: (identifier) @class.name)
(function_definition name: (identifier) @function.name)

; --- inheritance -----------------------------------------------------------
(class_definition superclasses: (argument_list (identifier) @extends.name))

; --- imports ---------------------------------------------------------------
(import_from_statement module_name: (dotted_name) @import.name)
(import_statement name: (dotted_name) @import.name)

; --- call sites ------------------------------------------------------------
(call function: (identifier) @call.name)
(call function: (attribute attribute: (identifier) @call.name))
