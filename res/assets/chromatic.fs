#version 330

in vec2 fragTexCoord;
in vec4 fragColor;

uniform sampler2D texture0;
uniform vec2 texSize;  // размер текстуры в пикселях
uniform float offset;  // смещение в пикселях (анимируется)

out vec4 finalColor;

void main() {
    // Смещение в пикселях -> в UV координатах
    float offsetX = offset / texSize.x;
    
    // Сэмплируем каналы с разным смещением
    vec4 cL = texture(texture0, fragTexCoord + vec2(-offsetX, 0.0));
    vec4 cC = texture(texture0, fragTexCoord);
    vec4 cR = texture(texture0, fragTexCoord + vec2(offsetX, 0.0));

    float r = cL.r;
    float g = cC.g;
    float b = cR.b;

    // Альфа — по объединению всех трёх сэмплов, иначе красный/синий «призрак»
    // за краем глифа (где центральный пиксель прозрачен) обрезается до нуля,
    // и хроматическая каёмка вообще не рисуется.
    float a = max(cL.a, max(cC.a, cR.a));

    finalColor = vec4(r, g, b, a) * fragColor;
}
