const output = document.getElementById("count");
let count = 0;

function show(value) {
    count = value;
    output.textContent = "Clicks · Нажатия — " + count;
    output.classList.toggle("active", count > 0);
    document.title = "Rarog counter — " + count;
}

document.getElementById("add").addEventListener("click", () => show(count + 1));
document.getElementById("reset").addEventListener("click", () => show(0));
