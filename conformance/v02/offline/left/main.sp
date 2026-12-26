.include "left.sp"
.include "right.sp"
.subckt pair a b
m1 a b a a mock w=width_a
m2 a b a a mock w=width_b
.ends pair
