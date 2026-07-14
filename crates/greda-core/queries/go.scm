; Go extraction — own-authored tree-sitter query (lane A).
; Same capture convention as php.scm. Go methods carry a receiver rather than
; nesting in a type; at the syntactic tier they are captured as `method.name`
; and, having no enclosing type node, emit as callables attached to the file.

; --- definitions -----------------------------------------------------------
(function_declaration name: (identifier) @function.name)
(method_declaration   name: (field_identifier) @method.name)
(type_spec            name: (type_identifier) @type.name)

; --- imports ---------------------------------------------------------------
(import_spec path: (interpreted_string_literal) @import.name)

; --- call sites ------------------------------------------------------------
(call_expression function: (identifier) @call.name)
(call_expression function: (selector_expression field: (field_identifier) @call.name))
