<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/mend-dark.gif">
    <img src="docs/assets/mend-light.gif" alt="mend fixing the typo &quot;mnd&quot; into &quot;mend&quot;" width="800">
  </picture>
</p>

mend is a local-only english spelling and grammar checker for all platforms.

this project was born of my own needs:

 - english is not my first language
 - sometimes i want to speak english on the internet (X, linkedin, etc...)
 - i don't want to make grammar mistakes
 - i want to learn more and improve my english
 - i don't want to lose my personality or talk like an AI just like everyone else

that's why i built mend.

select text, press a shortcut and voila!! grammar errors caught, people will understand you, you will learn!

the text **never** leaves your machine.

this project is possible because of:

- [Hex](https://github.com/anomalyco/hex) (the biggest inspiration for this project)
- [Harper](https://github.com/Automattic/harper) (amazing project, go check it out!)

also, you can choose to use an optional grammar model, which can be quite useful as the harper rules don't catch every mistake. 

the models are downloaded from huggingface and are completely optional.

currently, only tested on arch linux.
