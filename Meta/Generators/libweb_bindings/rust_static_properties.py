# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

"""The properties that the Rust bindings give an object in every realm, as a static table in the executable: see
Libraries/LibWeb/Bindings/Rust/src/bindings/static_properties.rs."""

from typing import Dict
from typing import List
from typing import Optional


class StaticProperties:
    """What the generated code does to give an object its properties, in their order: it attaches a static table with all
    of them, then runs the statements for what is not a constant."""

    def __init__(self, object_name: str, is_global_object: bool = False) -> None:
        self.object_name = object_name
        self.is_global_object = is_global_object
        self.properties: List[str] = []
        self.statements: List[str] = []
        self.condition_numbers: Dict[str, int] = {}

    def condition_number(self, condition: str) -> int:
        """The number that stands for the condition in the table. 0 stands for no condition."""
        return self.condition_numbers.setdefault(condition, 1 + len(self.condition_numbers))

    def add(self, definition: str, condition: Optional[str] = None, statement: Optional[str] = None) -> None:
        """Adds the property that the constant expression `definition` gives, for the realms that the expression
        `condition` holds for. The `statement` gives a property that is `filled` in the table its value."""
        if condition is not None:
            definition = f"{definition}.when({self.condition_number(condition)})"
        self.properties.append(definition)
        if statement is not None:
            self.add_statement(statement, condition)

    def add_statement(self, statement: str, condition: Optional[str] = None) -> None:
        if condition is not None:
            statement = f"if {condition} {{ {statement} }}"
        self.statements.append(statement)

    def add_unimplemented(self, name: str, condition: Optional[str] = None) -> None:
        """Records a member that the interface does not implement, which is no property."""
        self.add_statement(f'define_unimplemented_property(vm, {self.object_name}, "{name}");', condition)

    def __str__(self) -> str:
        """The statements that give the object its properties."""
        out = []
        if self.properties or self.is_global_object:
            properties = "".join(f"        {definition},\n" for definition in self.properties)
            if self.is_global_object:
                shared_array_buffer = self.condition_number(
                    f"global_object_exposes_shared_array_buffer({self.object_name})"
                )
                macro = f"global_property_table!(shared_array_buffer: {shared_array_buffer}, ["
            else:
                macro = "static_property_table!(["
            out.append(f"    let table = {macro}\n{properties}    ]);\n")
            table = "table"
            if self.condition_numbers:
                arms = "".join(
                    f"        {number} => {condition},\n" for condition, number in self.condition_numbers.items()
                )
                out.append(
                    f"    let table = table.variant(|condition| match condition {{\n{arms}"
                    '        _ => unreachable!("the table has no other conditions"),\n    });\n'
                )
            out.append(f"    {self.object_name}.define_static_properties(vm, {table});\n")
        out.extend(f"    {statement}\n" for statement in self.statements)
        return "".join(out)


def all_of(conditions: List[str]) -> Optional[str]:
    """The condition that all of `conditions` hold, or none if there are none."""
    return " && ".join(conditions) if conditions else None
