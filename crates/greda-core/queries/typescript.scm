; TypeScript / TSX extraction — own-authored tree-sitter query (lane A).
; Same capture convention as php.scm; interpreted generically in Rust.
; The TSX grammar shares these node kinds, so this query serves both.

; --- definitions -----------------------------------------------------------
(class_declaration          name: (type_identifier) @class.name)
(abstract_class_declaration name: (type_identifier) @class.name)
(interface_declaration      name: (type_identifier) @interface.name)
(enum_declaration           name: (identifier) @enum.name)
(type_alias_declaration     name: (type_identifier) @type.name)
(function_declaration       name: (identifier) @function.name)
(method_definition          name: (property_identifier) @method.name)

; --- inheritance -----------------------------------------------------------
(extends_clause (identifier) @extends.name)
(implements_clause (type_identifier) @implements.name)

; --- imports ---------------------------------------------------------------
(import_statement source: (string (string_fragment) @import.name))

; --- call sites ------------------------------------------------------------
(call_expression function: (identifier) @call.name)
(call_expression function: (member_expression property: (property_identifier) @call.name))
