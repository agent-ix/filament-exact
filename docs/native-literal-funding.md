# Native literal construction

The native text and JSON entry points use the Exact text and JSON builders.
They enforce each value's input, scalar and retained size limits through
`Bounds`. Builders account for their live collection and output bytes at
their owning boundary. Values move from the builder to the caller with their
retained allocation.

Integer and rational calculations inside number handling use the same
bounded scalar primitives as other Exact callers. Those primitives report
value-size refusals and physical allocation failures separately.
Cancellation is propagated when observed during long input and value
traversals.
