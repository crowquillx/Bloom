//! Controller inputs, sticks and triggers included, with their saved names.

text_enum! {
    /// Named by position on an Xbox controller. A pushed stick or trigger counts as a button.
    Button {
        A = "a", B = "b", X = "x", Y = "y", Back = "back", Start = "start",
        LeftShoulder = "left_shoulder", RightShoulder = "right_shoulder",
        LeftTrigger = "left_trigger", RightTrigger = "right_trigger",
        LeftStickButton = "left_stick_button", RightStickButton = "right_stick_button",
        DpadUp = "dpad_up", DpadDown = "dpad_down", DpadLeft = "dpad_left", DpadRight = "dpad_right",
        LeftStickUp = "left_stick_up", LeftStickDown = "left_stick_down", LeftStickLeft = "left_stick_left", LeftStickRight = "left_stick_right",
        RightStickUp = "right_stick_up", RightStickDown = "right_stick_down",
    }
}
