const field = document.getElementById("name");
const preview = document.getElementById("preview");

field.addEventListener("beforeinput", function (event) {
    if (event.inputType === "insertText" && /[0-9]/.test(event.data)) {
        event.preventDefault();
        document.title = "Live text — digits blocked";
    }
});

field.addEventListener("input", function (event) {
    preview.classList.remove("confirmed");
    const name = event.target.value;
    preview.textContent = name ? "Hello · Привет, " + name : "Hello · Привет";
    preview.classList.toggle("active", name.length > 0);
    document.title = name ? "Live text — " + name : "Live text";
});

let changes = 0;
field.addEventListener("change", function (event) {
    preview.classList.add("confirmed");
    document.title = "Change " + (++changes) + " — " + event.target.value;
});
