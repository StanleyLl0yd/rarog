const form = document.getElementById("greeting");
const field = document.getElementById("name");
const result = document.getElementById("result");

form.addEventListener("submit", function (event) {
    if (event.submitter === document.getElementById("preview")) {
        event.preventDefault();
        result.textContent = "Hello · Привет, " + field.value;
        result.classList.add("ready");
        document.title = "Preview — " + field.value;
    }
});
