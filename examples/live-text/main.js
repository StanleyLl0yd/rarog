const field = document.getElementById("name");
const preview = document.getElementById("preview");

field.addEventListener("input", function (event) {
    const name = event.target.value;
    preview.textContent = name ? "Hello · Привет, " + name : "Hello · Привет";
    preview.classList.toggle("active", name.length > 0);
    document.title = name ? "Live text — " + name : "Live text";
});
